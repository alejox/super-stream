//! Cuentas de Twitch y YouTube en Windows: iniciar sesión con un clic, retomar
//! la sesión guardada al abrir y poner sola la clave de emisión en Destinos.
//!
//! El OAuth lo hace el núcleo, igual que en macOS: Twitch con un código que se
//! escribe en su página y YouTube autorizando en el navegador (vuelve a la app
//! por `localhost`). No hace falta ningún navegador dentro de la app.

use super::{Shell, labelled, palette};
use crate::config::{Platform, TwitchAccount, YouTubeAccount};
use crate::i18n::tr;
use anyhow::{anyhow, bail};
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::dialog::{DialogClose, DialogFooter};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Sizable as _, StyledExt as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};
use superstream_core::twitch::{self, api as tw};
use superstream_core::youtube::{self, api as yt};

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) enum Login {
    #[default]
    Idle,
    /// Preparando el inicio de sesión (Twitch: pidiendo el código).
    Starting,
    /// Esperando a que autorices en el navegador; `code` es el de Twitch.
    Waiting { url: String, code: Option<String> },
    /// Autorizado: leyendo la cuenta y la clave de emisión.
    Finishing,
    Failed(String),
}

/// Una cuenta conectada (o conectándose).
pub(super) struct Account<C> {
    client: Option<Arc<C>>,
    pub login: Login,
    /// Cambia con cada intento: lo que llegue de uno anterior se descarta.
    attempt: u64,
    /// Cambia al conectar o desconectar.
    session: u64,
    /// La sesión guardada ya no vale: hay que volver a conectar.
    pub expired: bool,
    /// YouTube: corta la espera del navegador.
    cancel: Option<Arc<AtomicBool>>,
}

impl<C> Default for Account<C> {
    fn default() -> Self {
        Self { client: None, login: Login::Idle, attempt: 0, session: 0, expired: false, cancel: None }
    }
}

#[derive(Default)]
pub(super) struct Accounts {
    pub twitch: Account<tw::Client>,
    pub youtube: Account<yt::Client>,
}

/// Ejecuta `f` en un hilo propio (las llamadas HTTP bloquean) y espera su resultado.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> anyhow::Result<T> {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::Builder::new().name("accounts-api".into()).spawn(move || {
        let _ = tx.send_blocking(f());
    })?;
    rx.recv().await.map_err(|_| anyhow!(tr("La petición se interrumpió", "The request was interrupted")))?
}

fn missing_twitch_id() -> String {
    tr(
        "Esta versión se compiló sin el Client ID de Twitch (SUPERSTREAM_TWITCH_CLIENT_ID).",
        "This build has no Twitch Client ID (SUPERSTREAM_TWITCH_CLIENT_ID).",
    )
    .into()
}

impl Shell {
    // ---------- Al abrir ----------

    /// Retoma las sesiones guardadas y comprueba que la clave de emisión sigue siendo la misma.
    pub(super) fn resume_accounts(&mut self, cx: &mut Context<Self>) {
        if let Some(account) = self.config.twitch.clone() {
            match twitch::client_id() {
                Some(id) => {
                    let client = Arc::new(tw::Client::new(id, account.access_token, account.refresh_token));
                    self.twitch_session(client.clone(), cx);
                    let session = self.accounts.twitch.session;
                    cx.spawn(async move |this, cx| {
                        let result = blocking(move || {
                            client.validate()?;
                            client.stream_key(&account.user_id)
                        })
                        .await;
                        this.update(cx, |this, cx| {
                            if this.accounts.twitch.session != session {
                                return;
                            }
                            match result {
                                Ok(key) => {
                                    if this.config.apply_twitch_key(key, false) {
                                        this.save();
                                    }
                                }
                                Err(e) if tw::needs_login(&e) => this.accounts.twitch.expired = true,
                                Err(e) => log::warn!("Twitch: {e:#}"),
                            }
                            cx.notify();
                        })
                        .ok();
                    })
                    .detach();
                }
                None => self.accounts.twitch.expired = true,
            }
        }
        if let Some(account) = self.config.youtube.clone() {
            match youtube::credentials(&self.config.youtube_client) {
                Some(credentials) => {
                    let client = Arc::new(yt::Client::new(
                        credentials.id,
                        credentials.secret,
                        account.access_token,
                        account.refresh_token,
                    ));
                    self.youtube_session(client.clone(), cx);
                    let session = self.accounts.youtube.session;
                    cx.spawn(async move |this, cx| {
                        let result = blocking(move || client.ingest()).await;
                        this.update(cx, |this, cx| {
                            if this.accounts.youtube.session != session {
                                return;
                            }
                            match result {
                                Ok(ingest) => {
                                    if this.config.apply_youtube_ingest(ingest.server, ingest.key, false) {
                                        this.save();
                                    }
                                }
                                Err(e) if yt::needs_login(&e) => this.accounts.youtube.expired = true,
                                Err(e) => log::warn!("YouTube: {e:#}"),
                            }
                            cx.notify();
                        })
                        .ok();
                    })
                    .detach();
                }
                None => self.accounts.youtube.expired = true,
            }
        }
    }

    /// Empieza a usar `client` y guarda los tokens cada vez que se renuevan.
    fn twitch_session(&mut self, client: Arc<tw::Client>, cx: &mut Context<Self>) {
        let account = &mut self.accounts.twitch;
        account.session += 1;
        account.expired = false;
        let session = account.session;
        let (tx, rx) = async_channel::bounded::<(String, String)>(8);
        client.set_on_refresh(move |access, refresh| {
            let _ = tx.try_send((access, refresh));
        });
        account.client = Some(client.clone());
        if let Some(login) = self.config.twitch.as_ref().map(|a| a.login.clone()) {
            self.chat.update(cx, |chat, cx| chat.connect_twitch(client, login, cx));
        }
        cx.spawn(async move |this, cx| {
            while let Ok((access, refresh)) = rx.recv().await {
                let alive = this
                    .update(cx, |this, _| {
                        if this.accounts.twitch.session != session {
                            return false;
                        }
                        if let Some(saved) = this.config.twitch.as_mut() {
                            saved.access_token = access;
                            saved.refresh_token = refresh;
                            this.save();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    fn youtube_session(&mut self, client: Arc<yt::Client>, cx: &mut Context<Self>) {
        let account = &mut self.accounts.youtube;
        account.session += 1;
        account.expired = false;
        let session = account.session;
        let (tx, rx) = async_channel::bounded::<(String, String)>(8);
        client.set_on_refresh(move |access, refresh| {
            let _ = tx.try_send((access, refresh));
        });
        account.client = Some(client.clone());
        self.chat.update(cx, |chat, cx| chat.connect_youtube(client, cx));
        cx.spawn(async move |this, cx| {
            while let Ok((access, refresh)) = rx.recv().await {
                let alive = this
                    .update(cx, |this, _| {
                        if this.accounts.youtube.session != session {
                            return false;
                        }
                        if let Some(saved) = this.config.youtube.as_mut() {
                            saved.access_token = access;
                            saved.refresh_token = refresh;
                            this.save();
                        }
                        true
                    })
                    .unwrap_or(false);
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    // ---------- Twitch ----------

    fn twitch_login(&mut self, cx: &mut Context<Self>) {
        let Some(client_id) = twitch::client_id() else {
            self.accounts.twitch.login = Login::Failed(missing_twitch_id());
            cx.notify();
            return;
        };
        let account = &mut self.accounts.twitch;
        account.attempt += 1;
        let attempt = account.attempt;
        account.login = Login::Starting;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = twitch_device_login(&this, attempt, client_id, cx).await;
            this.update(cx, |this, cx| {
                if this.accounts.twitch.attempt != attempt {
                    return;
                }
                match result {
                    Ok((client, user, key)) => this.twitch_connected(client, user, key, cx),
                    Err(e) => this.accounts.twitch.login = Login::Failed(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn twitch_connected(&mut self, client: Arc<tw::Client>, user: tw::User, key: String, cx: &mut Context<Self>) {
        let (access_token, refresh_token) = client.tokens();
        self.config.twitch = Some(TwitchAccount {
            user_id: user.id,
            login: user.login,
            display_name: user.display_name,
            access_token,
            refresh_token,
        });
        self.config.apply_twitch_key(key, true);
        // Recién conectada, el chat se ve.
        self.config.ui.twitch_panel = true;
        self.save();
        self.accounts.twitch.login = Login::Idle;
        self.twitch_session(client, cx);
    }

    fn twitch_cancel(&mut self, cx: &mut Context<Self>) {
        self.accounts.twitch.attempt += 1;
        self.accounts.twitch.login = Login::Idle;
        cx.notify();
    }

    /// Cierra la sesión. La clave se queda en su destino: se puede seguir emitiendo.
    fn twitch_logout(&mut self, cx: &mut Context<Self>) {
        let account = &mut self.accounts.twitch;
        account.session += 1;
        account.attempt += 1;
        account.login = Login::Idle;
        account.expired = false;
        if let Some(client) = account.client.take() {
            let (access, _) = client.tokens();
            let client_id = client.client_id.clone();
            ::platform::process::spawn_detached("twitch-revoke", move || tw::revoke(&client_id, &access));
        }
        self.config.twitch = None;
        self.save();
        self.chat.update(cx, |chat, cx| chat.disconnect(Platform::Twitch, cx));
        cx.notify();
    }

    // ---------- YouTube ----------

    fn youtube_login(&mut self, cx: &mut Context<Self>) {
        let Some(youtube::Credentials { id: client_id, secret }) = youtube::credentials(&self.config.youtube_client) else {
            self.accounts.youtube.login = Login::Failed(
                tr("Pega antes el Client ID de tu cliente OAuth de Google.", "First paste your Google OAuth client's Client ID.").into(),
            );
            cx.notify();
            return;
        };
        let auth = match yt::Authorization::start(&client_id) {
            Ok(auth) => auth,
            Err(e) => {
                self.accounts.youtube.login = Login::Failed(format!("{e:#}"));
                cx.notify();
                return;
            }
        };
        let account = &mut self.accounts.youtube;
        if let Some(cancel) = account.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        account.cancel = Some(cancel.clone());
        account.attempt += 1;
        let attempt = account.attempt;
        account.login = Login::Waiting { url: auth.url.clone(), code: None };
        cx.open_url(&auth.url);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = async {
                let (id, secret2) = (client_id.clone(), secret.clone());
                let tokens = blocking(move || auth.finish(&id, secret2.as_deref(), &cancel)).await?;
                let active = this.update(cx, |this, cx| {
                    let active = this.accounts.youtube.attempt == attempt;
                    if active {
                        this.accounts.youtube.login = Login::Finishing;
                        cx.notify();
                    }
                    active
                })?;
                if !active {
                    bail!(tr("Cancelado", "Cancelled"));
                }
                let client = Arc::new(yt::Client::new(client_id, secret, tokens.access_token, tokens.refresh_token));
                let c = client.clone();
                // Sin clave (canal sin emisiones activadas) la cuenta se conecta igual.
                let (channel, ingest) = blocking(move || Ok((c.channel()?, c.ingest().ok()))).await?;
                Ok((client, channel, ingest))
            }
            .await;
            this.update(cx, |this, cx| {
                if this.accounts.youtube.attempt != attempt {
                    return;
                }
                this.accounts.youtube.cancel = None;
                match result {
                    Ok((client, channel, ingest)) => {
                        let (access_token, refresh_token) = client.tokens();
                        this.config.youtube =
                            Some(YouTubeAccount { channel_id: channel.id, title: channel.title, access_token, refresh_token });
                        if let Some(ingest) = ingest {
                            this.config.apply_youtube_ingest(ingest.server, ingest.key, true);
                        }
                        this.config.ui.twitch_panel = true;
                        this.save();
                        this.accounts.youtube.login = Login::Idle;
                        this.youtube_session(client, cx);
                    }
                    Err(e) => this.accounts.youtube.login = Login::Failed(format!("{e:#}")),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn youtube_cancel(&mut self, cx: &mut Context<Self>) {
        let account = &mut self.accounts.youtube;
        if let Some(cancel) = account.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        account.attempt += 1;
        account.login = Login::Idle;
        cx.notify();
    }

    fn youtube_logout(&mut self, cx: &mut Context<Self>) {
        self.youtube_cancel(cx);
        let account = &mut self.accounts.youtube;
        account.session += 1;
        account.expired = false;
        if let Some(client) = account.client.take() {
            let (access, refresh) = client.tokens();
            // Revocar el refresh token anula también los de acceso.
            ::platform::process::spawn_detached("youtube-revoke", move || {
                yt::revoke(if refresh.is_empty() { &access } else { &refresh });
            });
        }
        self.config.youtube = None;
        self.save();
        self.chat.update(cx, |chat, cx| chat.disconnect(Platform::YouTube, cx));
        cx.notify();
    }

    // ---------- Ventana «Cuentas» ----------

    /// Lo que se ve en la barra de título: quién está conectado.
    pub(super) fn accounts_label(&self) -> String {
        let names: Vec<&str> = [
            self.config.twitch.as_ref().map(|a| a.display_name.as_str()),
            self.config.youtube.as_ref().map(|a| a.title.as_str()),
        ]
        .into_iter()
        .flatten()
        .collect();
        if names.is_empty() { tr("Conectar Twitch y YouTube", "Connect Twitch & YouTube").into() } else { names.join(" · ") }
    }

    pub(super) fn open_accounts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let field = |value: &str, placeholder: &'static str, window: &mut Window, cx: &mut Context<Self>| {
            cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()).placeholder(placeholder))
        };
        let client_id = field(&self.config.youtube_client.id, "123…apps.googleusercontent.com", window, cx);
        let client_secret = field(&self.config.youtube_client.secret, tr("Secreto (si Google lo da)", "Secret (if Google gives one)"), window, cx);
        let shell = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, cx| {
            let body = match shell.upgrade() {
                Some(view) => {
                    let this = view.read(cx);
                    v_flex()
                        .gap_4()
                        .child(this.twitch_block(&shell, cx))
                        .child(this.youtube_block(&shell, (&client_id, &client_secret), cx))
                        .into_any_element()
                }
                None => div().into_any_element(),
            };
            dialog
                .title(tr("Cuentas", "Accounts"))
                .w(px(520.))
                .child(body)
                .footer(DialogFooter::new().child(DialogClose::new().trigger(|b: Button| b.primary().label(tr("Hecho", "Done")))))
        });
    }

    fn twitch_block(&self, shell: &WeakEntity<Shell>, cx: &App) -> Div {
        let account = &self.accounts.twitch;
        let act = |id: &'static str, label: &'static str, f: fn(&mut Shell, &mut Context<Shell>)| {
            let shell = shell.clone();
            Button::new(id).small().label(label).on_click(move |_, _, cx| {
                shell.update(cx, f).ok();
            })
        };
        let body = match (&account.login, &self.config.twitch) {
            (Login::Starting, _) => waiting(tr("Pidiendo el código a Twitch…", "Asking Twitch for a code…"), cx)
                .child(h_flex().child(act("twitch-cancel", tr("Cancelar", "Cancel"), Self::twitch_cancel).ghost())),
            (Login::Waiting { url, code }, _) => {
                let (url, code) = (url.clone(), code.clone().unwrap_or_default());
                v_flex()
                    .gap_2()
                    .child(hint(tr(
                        "Se ha abierto la página de Twitch en el navegador. Inicia sesión y escribe este código:",
                        "The Twitch page opened in your browser. Sign in and enter this code:",
                    ), cx))
                    .child(div().text_2xl().font_bold().text_color(palette::accent()).child(code.clone()))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Button::new("twitch-copy").small().outline().label(tr("Copiar código", "Copy code")).on_click(
                                move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(code.clone())),
                            ))
                            .child(Button::new("twitch-open").small().ghost().label(tr("Abrir la página otra vez", "Open the page again")).on_click(
                                move |_, _, cx| cx.open_url(&url),
                            ))
                            .child(act("twitch-cancel", tr("Cancelar", "Cancel"), Self::twitch_cancel).ghost()),
                    )
            }
            (Login::Finishing, _) => waiting(tr("Leyendo tu cuenta y la clave de emisión…", "Reading your account and stream key…"), cx),
            (_, Some(saved)) if !account.expired => v_flex()
                .gap_2()
                .child(status(palette::ok(), trf!("Conectado como {}", "Connected as {}", saved.display_name), cx))
                .child(hint(tr(
                    "La clave de emisión de Twitch ya está en Destinos. Al desconectar se queda allí.",
                    "The Twitch stream key is already in Destinations. It stays there if you disconnect.",
                ), cx))
                .child(h_flex().child(act("twitch-logout", tr("Desconectar", "Disconnect"), Self::twitch_logout).outline())),
            (login, saved) => {
                let failed = match login {
                    Login::Failed(e) => Some(e.clone()),
                    _ => None,
                };
                let expired = saved.as_ref().filter(|_| account.expired).map(|s| s.display_name.clone());
                let no_id = twitch::client_id().is_none();
                v_flex()
                    .gap_2()
                    .when_some(expired, |el, name| {
                        el.child(status(palette::warn(), trf!("La sesión de {name} ha caducado", "{name}'s session has expired"), cx))
                    })
                    .child(hint(tr(
                        "Inicia sesión y la clave de emisión de Twitch se pone sola en Destinos.",
                        "Sign in and your Twitch stream key is set up in Destinations automatically.",
                    ), cx))
                    .when(no_id, |el| el.child(error(missing_twitch_id())))
                    .when_some(failed, |el, e| el.child(error(e)))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(act("twitch-login", tr("Conectar con Twitch", "Connect with Twitch"), Self::twitch_login).primary().disabled(no_id))
                            .when(saved.is_some(), |el| el.child(act("twitch-logout", tr("Desconectar", "Disconnect"), Self::twitch_logout).ghost())),
                    )
            }
        };
        block("Twitch", body, cx)
    }

    fn youtube_block(&self, shell: &WeakEntity<Shell>, (client_id, client_secret): (&Entity<InputState>, &Entity<InputState>), cx: &App) -> Div {
        let account = &self.accounts.youtube;
        let act = |id: &'static str, label: &'static str, f: fn(&mut Shell, &mut Context<Shell>)| {
            let shell = shell.clone();
            Button::new(id).small().label(label).on_click(move |_, _, cx| {
                shell.update(cx, f).ok();
            })
        };
        let body = match (&account.login, &self.config.youtube) {
            (Login::Waiting { url, .. }, _) => {
                let url = url.clone();
                v_flex()
                    .gap_2()
                    .child(hint(tr(
                        "Se ha abierto Google en el navegador: elige tu cuenta y permite el acceso. Al terminar, vuelve aquí.",
                        "Google opened in your browser: pick your account and allow access. When done, come back here.",
                    ), cx))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(Button::new("youtube-open").small().outline().label(tr("Abrir la página otra vez", "Open the page again")).on_click(
                                move |_, _, cx| cx.open_url(&url),
                            ))
                            .child(act("youtube-cancel", tr("Cancelar", "Cancel"), Self::youtube_cancel).ghost()),
                    )
            }
            (Login::Starting | Login::Finishing, _) => {
                waiting(tr("Leyendo tu canal y la clave de emisión…", "Reading your channel and stream key…"), cx)
            }
            (_, Some(saved)) if !account.expired => v_flex()
                .gap_2()
                .child(status(palette::ok(), trf!("Conectado como {}", "Connected as {}", saved.title), cx))
                .child(hint(tr(
                    "Si el destino de YouTube no tenía clave, ya tiene la de tu canal. Al desconectar se queda allí.",
                    "If the YouTube destination had no key, it now has your channel's. It stays there if you disconnect.",
                ), cx))
                .child(h_flex().child(act("youtube-logout", tr("Desconectar", "Disconnect"), Self::youtube_logout).outline())),
            (login, saved) => {
                let failed = match login {
                    Login::Failed(e) => Some(e.clone()),
                    _ => None,
                };
                let expired = saved.as_ref().filter(|_| account.expired).map(|s| s.title.clone());
                // Con un cliente integrado en la build no hay nada que pegar.
                let asks_client = youtube::built_in().is_none();
                let login = {
                    let (shell, id, secret) = (shell.clone(), client_id.clone(), client_secret.clone());
                    Button::new("youtube-login").small().primary().label(tr("Conectar con YouTube", "Connect with YouTube")).on_click(
                        move |_, _, cx| {
                            let (id, secret) = (id.read(cx).value().trim().to_string(), secret.read(cx).value().trim().to_string());
                            shell
                                .update(cx, |this, cx| {
                                    if asks_client {
                                        this.config.youtube_client.id = id;
                                        this.config.youtube_client.secret = secret;
                                        this.save();
                                    }
                                    this.youtube_login(cx);
                                })
                                .ok();
                        },
                    )
                };
                v_flex()
                    .gap_2()
                    .when_some(expired, |el, name| {
                        el.child(status(palette::warn(), trf!("La sesión de {name} ha caducado", "{name}'s session has expired"), cx))
                    })
                    .child(hint(tr(
                        "Inicia sesión con tu cuenta de Google: la clave de emisión de tu canal se pone sola en Destinos.",
                        "Sign in with your Google account: your channel's stream key is set up in Destinations automatically.",
                    ), cx))
                    .when(asks_client, |el| {
                        el.child(hint(tr(
                            "Hace falta un cliente OAuth de Google de tipo «App de escritorio» con la YouTube Data API v3 activada (Google Cloud → Credenciales).",
                            "You need a Google OAuth client of type “Desktop app” with the YouTube Data API v3 enabled (Google Cloud → Credentials).",
                        ), cx))
                        .child(labelled("Client ID", Input::new(client_id).small()))
                        .child(labelled(tr("Secreto del cliente", "Client secret"), Input::new(client_secret).small().mask_toggle()))
                    })
                    .when_some(failed, |el, e| el.child(error(e)))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(login)
                            .when(asks_client, |el| {
                                el.child(Button::new("youtube-console").small().ghost().label(tr("Abrir Google Cloud", "Open Google Cloud")).on_click(
                                    |_, _, cx| cx.open_url("https://console.cloud.google.com/apis/credentials"),
                                ))
                            })
                            .when(saved.is_some(), |el| el.child(act("youtube-logout", tr("Desconectar", "Disconnect"), Self::youtube_logout).ghost())),
                    )
            }
        };
        block("YouTube", body, cx)
    }
}

/// Twitch con el flujo de «código de dispositivo»: se abre su página, se
/// escribe el código y se espera a que lo acepte.
async fn twitch_device_login(
    this: &WeakEntity<Shell>,
    attempt: u64,
    client_id: String,
    cx: &mut AsyncApp,
) -> anyhow::Result<(Arc<tw::Client>, tw::User, String)> {
    let id = client_id.clone();
    let code = blocking(move || tw::start_device_flow(&id)).await?;
    let active = this.update(cx, |this, cx| {
        if this.accounts.twitch.attempt != attempt {
            return false;
        }
        this.accounts.twitch.login = Login::Waiting { url: code.verification_uri.clone(), code: Some(code.user_code.clone()) };
        cx.open_url(&code.verification_uri);
        cx.notify();
        true
    })?;
    if !active {
        bail!(tr("Cancelado", "Cancelled"));
    }
    let deadline = Instant::now() + Duration::from_secs(code.expires_in.max(60));
    let interval = Duration::from_secs(code.interval.clamp(1, 30));
    let tokens = loop {
        cx.background_executor().timer(interval).await;
        if !this.update(cx, |this, _| this.accounts.twitch.attempt == attempt)? {
            bail!(tr("Cancelado", "Cancelled"));
        }
        if Instant::now() > deadline {
            bail!(tr("El código ha caducado. Vuelve a intentarlo.", "The code has expired. Try again."));
        }
        let (id, device_code) = (client_id.clone(), code.device_code.clone());
        match blocking(move || tw::poll_device(&id, &device_code)).await? {
            tw::DevicePoll::Pending => continue,
            tw::DevicePoll::Done(tokens) => break tokens,
        }
    };
    this.update(cx, |this, cx| {
        this.accounts.twitch.login = Login::Finishing;
        cx.notify();
    })?;
    let client = Arc::new(tw::Client::new(client_id, tokens.access_token, tokens.refresh_token));
    let c = client.clone();
    let (user, key) = blocking(move || {
        let user = c.user()?;
        let key = c.stream_key(&user.id)?;
        Ok((user, key))
    })
    .await?;
    Ok((client, user, key))
}

fn block(title: &'static str, body: Div, cx: &App) -> Div {
    let theme = cx.theme();
    v_flex()
        .gap_2()
        .p_3()
        .rounded(px(8.))
        .border_1()
        .border_color(theme.border)
        .bg(theme.muted)
        .child(div().text_sm().font_semibold().child(title))
        .child(body)
}

fn hint(text: &'static str, cx: &App) -> Div {
    div().text_xs().text_color(cx.theme().muted_foreground).child(text)
}

fn error(text: String) -> Div {
    div().text_xs().text_color(palette::live()).child(text)
}

fn status(color: Hsla, text: String, _: &App) -> Div {
    h_flex().gap_2().text_sm().child(div().size(px(8.)).rounded_full().bg(color).flex_none()).child(text)
}

fn waiting(text: &'static str, cx: &App) -> Div {
    v_flex().gap_2().child(div().text_sm().text_color(cx.theme().muted_foreground).child(text))
}

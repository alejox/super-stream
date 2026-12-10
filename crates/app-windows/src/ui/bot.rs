//! La ventana «Bot del chat»: comandos, mensajes automáticos y respuestas a
//! eventos. Edita una copia de los ajustes y avisa (`BotEdited`) con cada
//! cambio; la ventana principal la guarda y se la pasa al chat.

use crate::config::{BotCommand, BotSettings, BotTimer, StreamEvent};
use crate::i18n::tr;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme as _, IconName, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::prelude::*;
use gpui_kit::*;

/// Los ajustes han cambiado: están en `BotEditor::settings`.
pub struct BotEdited;

pub struct BotEditor {
    pub settings: BotSettings,
    commands: Vec<(u64, Entity<InputState>, Entity<InputState>)>,
    timers: Vec<(u64, Entity<InputState>)>,
    replies: Vec<(StreamEvent, Entity<InputState>)>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<BotEdited> for BotEditor {}

impl BotEditor {
    pub fn new(settings: BotSettings, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut this = Self { settings, commands: Vec::new(), timers: Vec::new(), replies: Vec::new(), _subscriptions: Vec::new() };
        this.sync_inputs(window, cx);
        this
    }

    fn input(
        &mut self,
        value: &str,
        placeholder: &'static str,
        set: impl Fn(&mut BotSettings, String) + 'static,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let state = cx.new(|cx| InputState::new(window, cx).default_value(value.to_string()).placeholder(placeholder));
        self._subscriptions.push(cx.subscribe(&state, move |this: &mut Self, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                let value = state.read(cx).value().to_string();
                set(&mut this.settings, value);
                cx.emit(BotEdited);
            }
        }));
        state
    }

    /// Crea los campos de los comandos y mensajes nuevos y quita los de los borrados.
    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.settings.clone();
        self.commands.retain(|(id, ..)| settings.commands.iter().any(|c| c.id == *id));
        self.timers.retain(|(id, _)| settings.timers.iter().any(|t| t.id == *id));
        for command in &settings.commands {
            if self.commands.iter().any(|(id, ..)| *id == command.id) {
                continue;
            }
            let id = command.id;
            let trigger = self.input(&command.trigger, "!discord", move |b, v| {
                if let Some(c) = b.commands.iter_mut().find(|c| c.id == id) {
                    c.trigger = v;
                }
            }, window, cx);
            let response = self.input(&command.response, tr("Lo que contesta el bot", "What the bot replies"), move |b, v| {
                if let Some(c) = b.commands.iter_mut().find(|c| c.id == id) {
                    c.response = v;
                }
            }, window, cx);
            self.commands.push((id, trigger, response));
        }
        for timer in &settings.timers {
            if self.timers.iter().any(|(id, _)| *id == timer.id) {
                continue;
            }
            let id = timer.id;
            let text = self.input(&timer.text, tr("¡Sígueme en redes! …", "Follow me on socials! …"), move |b, v| {
                if let Some(t) = b.timers.iter_mut().find(|t| t.id == id) {
                    t.text = v;
                }
            }, window, cx);
            self.timers.push((id, text));
        }
        if self.replies.is_empty() {
            for event in StreamEvent::ALL {
                let text = self.input(&settings.reply(event).text, "", move |b, v| b.reply_mut(event).text = v, window, cx);
                self.replies.push((event, text));
            }
        }
    }

    fn edit(&mut self, edit: impl FnOnce(&mut BotSettings), window: &mut Window, cx: &mut Context<Self>) {
        edit(&mut self.settings);
        self.sync_inputs(window, cx);
        cx.emit(BotEdited);
        cx.notify();
    }

    fn switch(&self, id: impl Into<ElementId>, checked: bool, set: fn(&mut BotSettings, bool), cx: &mut Context<Self>) -> Switch {
        Switch::new(id).small().checked(checked).on_change(cx.listener(move |this, on: &bool, window, cx| {
            let on = *on;
            this.edit(|b| set(b, on), window, cx);
        }))
    }
}

/// Un desplegable con `options`; al elegir, `pick` cambia los ajustes.
fn choice(
    id: impl Into<ElementId>,
    options: Vec<(String, u32)>,
    current: u32,
    pick: impl Fn(&mut BotSettings, u32) + Clone + 'static,
    cx: &mut Context<BotEditor>,
) -> impl IntoElement {
    let label = options.iter().find(|(_, v)| *v == current).map_or_else(|| current.to_string(), |(l, _)| l.clone());
    let editor = cx.entity().downgrade();
    Button::new(id).outline().small().label(label).dropdown_menu(move |mut menu, _, _| {
        for (label, value) in &options {
            let (editor, pick, value) = (editor.clone(), pick.clone(), *value);
            menu = menu.item(PopupMenuItem::new(label.clone()).checked(value == current).on_click(move |_, window, cx| {
                let pick = pick.clone();
                editor.update(cx, |this, cx| this.edit(|b| pick(b, value), window, cx)).ok();
            }));
        }
        menu
    })
}

impl Render for BotEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bot = self.settings.clone();
        let muted = cx.theme().muted_foreground;
        let heading = |title: &'static str, hint: &'static str| {
            v_flex()
                .child(div().pt_4().pb_1().text_sm().font_semibold().child(title))
                .child(div().pb_2().text_xs().text_color(muted).child(hint))
        };
        let row = |label: &'static str, hint: Option<&'static str>, control: Switch| {
            h_flex()
                .gap_3()
                .py_1()
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(div().text_sm().child(label))
                        .when_some(hint, |el, hint| el.child(div().text_xs().text_color(muted).child(hint))),
                )
                .child(control)
        };
        let remove = |id: (&'static str, usize), tip: &'static str| Button::new(id).ghost().xsmall().icon(IconName::Delete).tooltip(tip);
        let cooldowns: Vec<(String, u32)> = [0u32, 10, 30, 60, 300]
            .iter()
            .map(|s| {
                let label = match s {
                    0 => tr("Sin espera", "No wait").to_string(),
                    s if s % 60 == 0 => trf!("Cada {m} min", "Every {m} min", m = s / 60),
                    s => trf!("Cada {s} s", "Every {s} s", s = s),
                };
                (label, *s)
            })
            .collect();
        let commands: Vec<AnyElement> = bot
            .commands
            .iter()
            .filter_map(|command| {
                let (_, trigger, response) = self.commands.iter().find(|(id, ..)| *id == command.id)?;
                let id = command.id;
                Some(
                    h_flex()
                        .gap_2()
                        .py_1()
                        .child(Switch::new(("bot-command-on", id as usize)).small().checked(command.enabled).on_change(cx.listener(
                            move |this, on: &bool, window, cx| {
                                let on = *on;
                                this.edit(|b| b.commands.iter_mut().filter(|c| c.id == id).for_each(|c| c.enabled = on), window, cx)
                            },
                        )))
                        .child(div().w(px(120.)).flex_none().child(Input::new(trigger).small()))
                        .child(div().flex_1().min_w_0().child(Input::new(response).small()))
                        .child(choice(("bot-command-wait", id as usize), cooldowns.clone(), command.cooldown, move |b, s| {
                            b.commands.iter_mut().filter(|c| c.id == id).for_each(|c| c.cooldown = s)
                        }, cx))
                        .child(
                            Switch::new(("bot-command-mods", id as usize))
                                .small()
                                .checked(command.mods_only)
                                .label(tr("Mods", "Mods"))
                                .tooltip(tr("Sólo moderadores y tú", "Only moderators and you"))
                                .on_change(cx.listener(move |this, on: &bool, window, cx| {
                                    let on = *on;
                                    this.edit(|b| b.commands.iter_mut().filter(|c| c.id == id).for_each(|c| c.mods_only = on), window, cx)
                                })),
                        )
                        .child(remove(("bot-command-remove", id as usize), tr("Quitar este comando", "Remove this command")).on_click(
                            cx.listener(move |this, _: &ClickEvent, window, cx| this.edit(|b| b.commands.retain(|c| c.id != id), window, cx)),
                        ))
                        .into_any_element(),
                )
            })
            .collect();
        let minutes: Vec<(String, u32)> =
            [5u32, 10, 15, 20, 30, 45, 60].iter().map(|m| (trf!("Cada {m} min", "Every {m} min", m = m), *m)).collect();
        let chatter: Vec<(String, u32)> = [0u32, 3, 5, 10, 20]
            .iter()
            .map(|n| {
                let label = if *n == 0 { tr("Aunque no haya chat", "Even with no chat").to_string() } else { trf!("Tras {n} mensajes", "After {n} messages", n = n) };
                (label, *n)
            })
            .collect();
        let timers: Vec<AnyElement> = bot
            .timers
            .iter()
            .filter_map(|timer| {
                let (_, text) = self.timers.iter().find(|(id, _)| *id == timer.id)?;
                let id = timer.id;
                Some(
                    h_flex()
                        .gap_2()
                        .py_1()
                        .child(Switch::new(("bot-timer-on", id as usize)).small().checked(timer.enabled).on_change(cx.listener(
                            move |this, on: &bool, window, cx| {
                                let on = *on;
                                this.edit(|b| b.timers.iter_mut().filter(|t| t.id == id).for_each(|t| t.enabled = on), window, cx)
                            },
                        )))
                        .child(div().flex_1().min_w_0().child(Input::new(text).small()))
                        .child(choice(("bot-timer-every", id as usize), minutes.clone(), timer.minutes, move |b, v| {
                            b.timers.iter_mut().filter(|t| t.id == id).for_each(|t| t.minutes = v)
                        }, cx))
                        .child(choice(("bot-timer-after", id as usize), chatter.clone(), timer.min_messages, move |b, v| {
                            b.timers.iter_mut().filter(|t| t.id == id).for_each(|t| t.min_messages = v)
                        }, cx))
                        .child(remove(("bot-timer-remove", id as usize), tr("Quitar este mensaje", "Remove this message")).on_click(
                            cx.listener(move |this, _: &ClickEvent, window, cx| this.edit(|b| b.timers.retain(|t| t.id != id), window, cx)),
                        ))
                        .into_any_element(),
                )
            })
            .collect();
        let replies: Vec<AnyElement> = self
            .replies
            .iter()
            .map(|(event, text)| {
                let event = *event;
                h_flex()
                    .gap_2()
                    .py_1()
                    .child(Switch::new(("bot-reply-on", event as usize)).small().checked(bot.reply(event).enabled).on_change(cx.listener(
                        move |this, on: &bool, window, cx| {
                            let on = *on;
                            this.edit(|b| b.reply_mut(event).enabled = on, window, cx)
                        },
                    )))
                    .child(div().w(px(190.)).flex_none().text_sm().truncate().child(event.label()))
                    .child(div().flex_1().min_w_0().child(Input::new(text).small()))
                    .into_any_element()
            })
            .collect();
        let add = |id: &'static str, label: &'static str| Button::new(id).outline().small().icon(IconName::Plus).label(label);
        v_flex()
            .child(div().pb_2().text_xs().text_color(muted).child(tr(
                "Escribe con tu cuenta en el chat de tu canal: contesta comandos como «!discord», manda mensajes cada cierto tiempo y da las gracias por raids, seguidores y suscripciones. Entre dos mensajes suyos pasan al menos 2 segundos, y nunca se contesta a sí mismo.",
                "It writes with your account in your channel's chat: it answers commands like “!discord”, posts messages every so often and thanks raids, followers and subscriptions. At least 2 seconds pass between two of its messages, and it never answers itself.",
            )))
            .child(row(tr("Activar el bot", "Turn on the bot"), None, self.switch("bot-on", bot.enabled, |b, on| b.enabled = on, cx)))
            .child(row(
                "Twitch",
                Some(tr("Con la cuenta de Twitch conectada.", "With the connected Twitch account.")),
                self.switch("bot-twitch", bot.twitch, |b, on| b.twitch = on, cx),
            ))
            .child(row(
                "YouTube",
                Some(tr(
                    "Sólo con un directo activo. Cada mensaje gasta bastante cuota diaria de la API de YouTube: si se acaba, el chat deja de leerse hasta el día siguiente.",
                    "Only with an active live stream. Each message uses a good chunk of the YouTube API's daily quota: if it runs out, the chat stops loading until the next day.",
                )),
                self.switch("bot-youtube", bot.youtube, |b, on| b.youtube = on, cx),
            ))
            .child(heading(
                tr("Comandos", "Commands"),
                tr(
                    "Se activan cuando un mensaje empieza por ellos. Varios separados por comas («!discord, !dc»). En la respuesta: {usuario} es quien lo escribe, {objetivo} lo que pone detrás («!so @alguien») y {comandos} la lista de comandos.",
                    "They trigger when a message starts with them. Several separated by commas (“!discord, !dc”). In the reply: {user} is who wrote it, {target} what comes after (“!so @someone”) and {commands} the list of commands.",
                ),
            ))
            .children(commands)
            .child(h_flex().pt_1().child(add("bot-command-add", tr("Añadir comando", "Add command")).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| this.edit(|b| b.commands.push(BotCommand::default()), window, cx),
            ))))
            .child(heading(
                tr("Mensajes automáticos", "Timed messages"),
                tr(
                    "Cada cierto tiempo, y sólo si ha habido algo de chat desde el anterior (para no hablar solo).",
                    "Every so often, and only if there's been some chat since the last one (so it doesn't talk to itself).",
                ),
            ))
            .child(row(
                tr("Sólo mientras emites", "Only while streaming"),
                None,
                self.switch("bot-timers-live", bot.timers_only_live, |b, on| b.timers_only_live = on, cx),
            ))
            .children(timers)
            .child(h_flex().pt_1().child(add("bot-timer-add", tr("Añadir mensaje", "Add message")).on_click(cx.listener(
                |this, _: &ClickEvent, window, cx| this.edit(|b| b.timers.push(BotTimer::default()), window, cx),
            ))))
            .child(heading(
                tr("Respuestas a eventos", "Event replies"),
                tr(
                    "{usuario} es quien lo hace, {cantidad} los meses, regalos, espectadores de la raid o bits, y {mensaje} lo que escribe. Los seguidores nuevos, sólo en Twitch.",
                    "{user} is who did it, {amount} the months, gifts, raid viewers or bits, and {message} what they wrote. New followers, Twitch only.",
                ),
            ))
            .children(replies)
    }
}

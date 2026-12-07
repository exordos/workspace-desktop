//! Показывает состояние черновика и общие нижние кнопки рабочего диалога и галереи.

use crate::gpui_client::ui::popup;
use gpui::{Div, Stateful};

use super::*;

impl MailCompose {
    /// Закрепляет под полями отправку, действия с черновиком и результат операции.
    pub(super) fn compose_footer(
        &self,
        palette: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let language = self.language;
        let mut footer = div().flex().flex_col().flex_none().gap_3();
        if self.invalid {
            footer = footer.child(
                label(
                    palette,
                    TextRole::Label,
                    language.tr("mail.compose.invalid"),
                )
                .text_color(palette.danger),
            );
        }
        if let Some(status) = self.live.as_ref().and_then(|live| live.state.status) {
            footer = footer.child(
                label(palette, TextRole::Label, language.tr(status)).debug_selector(move || {
                    match status {
                        "mail.page.deliveryQueued" => "mail-delivery-queued".into(),
                        "mail.page.deliverySent" => "mail-delivery-sent".into(),
                        "mail.page.deliveryFailed" => "mail-delivery-failed".into(),
                        _ => "mail-compose-status".into(),
                    }
                }),
            );
        } else if self.sent {
            footer = footer.child(label(
                palette,
                TextRole::Label,
                language.tr("mail.compose.sent"),
            ));
        }
        if self.live.is_none() && (self.options || self.scheduled.is_some()) {
            footer = footer.child(self.render_schedule(palette, cx));
        }

        let uploads_done = !self.attachment_upload_busy();
        let mut commands = div().flex().flex_wrap().items_center().gap_2();
        if self.fields_editable() {
            let can_send = self
                .live
                .as_ref()
                .map_or(!self.sent, |live| live.can_send && uploads_done);
            commands = commands.child(self.split_send(can_send, uploads_done, palette, window, cx));
        }
        if let Some(live) = &self.live {
            if live.state.checking_delivery {
                commands = commands.child(self.draft_command(
                    "mail-compose-check-delivery",
                    "mail.page.checkDelivery",
                    true,
                    || ComposeEvent::Delivery,
                    palette,
                    cx,
                ));
            }
            if live.state.reload_draft {
                commands = commands.child(self.draft_command(
                    "mail-compose-reload-draft",
                    "mail.page.reloadDraft",
                    true,
                    || ComposeEvent::ReloadDraft,
                    palette,
                    cx,
                ));
            }
        }

        let mut row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(commands.min_w_0().max_w_full());
        if self.fields_editable() {
            let can_delete = self
                .live
                .as_ref()
                .is_none_or(|live| live.state.stored && uploads_done);
            row = row.child(self.discard_button(can_delete, palette, cx).ml_auto());
        }
        footer.child(row)
    }

    /// Рисует две части кнопки отправки и подключает события выбранного режима.
    fn split_send(
        &self,
        can_send: bool,
        uploads_done: bool,
        palette: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut send_button = Button::new(
            "mail-compose-send",
            self.language.tr("mail.compose.sendAll"),
        );
        send_button.appearance = ButtonAppearance::Primary;
        send_button.icon = Some(Icon::MailSend);
        send_button.disabled = !can_send;
        let send = cx.weak_entity();
        let options = cx.weak_entity();
        let mut options_button = Button::new("mail-compose-send-options", "");
        options_button.icon = Some(Icon::MailComposeSplitArrow);
        options_button.appearance = ButtonAppearance::Primary;
        let options_title = self.language.tr("mail.compose.options");

        let split = div()
            .id("mail-compose-split")
            .debug_selector(|| "mail-compose-split".into())
            .flex()
            .w_full()
            .h(px(40.))
            .gap(px(1.))
            .rounded(px(8.))
            .overflow_hidden()
            .child(
                send_button
                    .render_with_icon_size(palette, None, px(28.), move |_, app| {
                        let _ = send.update(app, |view, cx| {
                            if view.live.is_some() {
                                cx.emit(ComposeEvent::Send);
                            } else {
                                view.send(cx);
                            }
                        });
                    })
                    .flex_1()
                    .min_w_0()
                    .max_w(px(179.))
                    .h(px(40.))
                    .debug_selector(|| "mail-compose-send-part".into())
                    .rounded_none()
                    .rounded_l(px(8.)),
            )
            .child(
                options_button
                    .render_with_icon_size(
                        palette,
                        Some(&self.options_focus),
                        px(17.),
                        move |window, app| {
                            let _ = options.update(app, |view, cx| {
                                view.options = !view.options;
                                if view.live.is_some()
                                    && view.options
                                    && !view.attachment_upload_busy()
                                {
                                    view.save_focus.focus(window);
                                }
                                cx.notify();
                            });
                        },
                    )
                    .flex_none()
                    .w(px(44.))
                    .h(px(40.))
                    .debug_selector(|| "mail-compose-options-part".into())
                    .rounded_none()
                    .rounded_r(px(8.))
                    .tooltip(move |_, cx| popup::tooltip(palette, options_title.into(), cx)),
            );

        div()
            .relative()
            .w(px(224.))
            .max_w_full()
            .child(split)
            .when(self.live.is_some() && self.options, |wrapper| {
                wrapper.child(self.send_menu(uploads_done, palette, window, cx))
            })
    }

    /// Открывает сохранение над нижним рядом, сохраняя его место и возвращая фокус к стрелке.
    fn send_menu(
        &self,
        uploads_done: bool,
        palette: Palette,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let target = cx.weak_entity();
        let mut save = Button::new("mail-compose-save", self.language.tr("mail.page.saveDraft"));
        save.appearance = ButtonAppearance::Ghost;
        save.disabled = !uploads_done;
        popup::menu_surface(
            "mail-compose-send-menu",
            palette,
            window.viewport_size(),
            px(224.),
            px(64.),
        )
        .absolute()
        .left_0()
        .bottom(px(44.))
        .max_w_full()
        .debug_selector(|| "mail-compose-send-menu".into())
        .on_mouse_down_out(cx.listener(|view, _, window, cx| {
            cx.stop_propagation();
            view.options = false;
            view.options_focus.focus(window);
            cx.notify();
        }))
        .child(
            save.render(palette, Some(&self.save_focus), move |window, app| {
                let _ = target.update(app, |view, cx| {
                    view.options = false;
                    view.options_focus.focus(window);
                    cx.emit(ComposeEvent::Save);
                    cx.notify();
                });
            })
            .w_full()
            .h(px(36.))
            .debug_selector(|| "mail-compose-save".into()),
        )
    }

    /// Просит рабочий экран удалить черновик или сразу закрывает демонстрационный диалог.
    fn discard_button(
        &self,
        enabled: bool,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let target = cx.weak_entity();
        let mut button = Button::new(
            "mail-compose-discard",
            self.language.tr("mail.compose.remove"),
        );
        button.icon = Some(Icon::MailDelete);
        button.disabled = !enabled;
        let mut discard_palette = palette;
        discard_palette.text = palette.danger;
        button
            .render_with_icon_size(discard_palette, None, px(28.), move |_, app| {
                let _ = target.update(app, |view, cx| {
                    if view.live.is_some() {
                        cx.emit(ComposeEvent::Delete);
                    } else {
                        view.request_close(cx);
                    }
                });
            })
            .w(px(123.))
            .max_w_full()
            .h(px(40.))
            .debug_selector(|| "mail-compose-discard".into())
    }

    /// Передаёт действие с черновиком рабочему экрану, который ведёт запросы.
    fn draft_command(
        &self,
        id: &'static str,
        key: &'static str,
        enabled: bool,
        event: fn() -> ComposeEvent,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let target = cx.weak_entity();
        let mut button = Button::new(id, self.language.tr(key));
        button.appearance = ButtonAppearance::Ghost;
        button.disabled = !enabled;
        button
            .render(palette, None, move |_, app| {
                let _ = target.update(app, |_, cx| cx.emit(event()));
            })
            .h(px(40.))
            .max_w_full()
            .debug_selector(move || id.into())
    }
}

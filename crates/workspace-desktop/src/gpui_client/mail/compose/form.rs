//! Собирает поля, панели и тело письма в общей прокручиваемой области диалога.

use gpui::{Div, Stateful};

use super::*;

impl MailCompose {
    /// Рисует одну форму для рабочего черновика и примеров галереи.
    pub(super) fn compose_fields(&self, palette: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let mut fields = div()
            .flex()
            .flex_col()
            .flex_none()
            .min_h_full()
            .gap_3()
            .child(self.recipient_row(0, palette, cx));
        if self.expanded {
            fields = fields
                .child(self.recipient_row(1, palette, cx))
                .child(self.recipient_row(2, palette, cx));
        }
        fields = fields.child(self.subject_row(palette, cx));
        if let Some(live) = self.live.as_ref().filter(|_| self.show_sender) {
            fields = fields.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(
                        label(
                            palette,
                            TextRole::Caption,
                            self.language.tr("mail.compose.from"),
                        )
                        .flex_none(),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(crate::gpui_client::ui::ellipsized_label(
                                palette,
                                TextRole::Body,
                                live.sender.clone(),
                            ))
                            .debug_selector(|| "mail-compose-sender-address".into()),
                    ),
            );
        }
        let mut body = div().flex_1().min_w_0().min_h(px(80.));
        if self.fields_editable() {
            body = body.child(self.body.clone());
        } else {
            // Сохраняет размеры редактируемого поля во время отправки и проверки черновика.
            body = body.child(
                div().py(px(7.)).child(
                    div()
                        .id("mail-compose-read-only-body")
                        .max_h(px(112.))
                        .overflow_y_scroll()
                        .debug_selector(|| "mail-compose-read-only-body".into())
                        .child(
                            label(
                                palette,
                                TextRole::Body,
                                self.body.read(cx).text().to_owned(),
                            )
                            .text_size(px(16.))
                            .line_height(px(24.)),
                        ),
                ),
            );
        }
        // Прокрутка полей оставляет заголовок и команды отправки на месте в узком окне.
        div()
            .id("mail-compose-fields")
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .child(
                fields
                    .child(self.insert_row(palette, cx))
                    .children(self.compose_attachments(palette, cx))
                    .child(self.format_row(palette))
                    .child(body),
            )
    }

    /// Показывает тему и команды раскрытия адресов из макета.
    fn subject_row(&self, palette: Palette, cx: &mut Context<Self>) -> Stateful<Div> {
        let expand = cx.weak_entity();
        let sender = expand.clone();
        let recipient = self.inputs[0].clone();
        let sender_address = self.live.as_ref().map_or_else(
            || ["workspace@example.com", "team@example.com"][self.sender_index].to_owned(),
            |live| live.sender.clone(),
        );
        div()
            .id("mail-compose-subject-row")
            .debug_selector(|| "mail-compose-subject-row".into())
            .flex()
            .items_center()
            .gap(px(12.))
            .h(px(19.))
            .overflow_hidden()
            .child(
                label(
                    palette,
                    TextRole::Body,
                    self.language.tr("mail.compose.subject"),
                )
                .text_color(palette.icon),
            )
            .child(div().flex_1().min_w_0().child(self.subject.clone()))
            .child(
                text_action(
                    "mail-compose-expand-addresses",
                    self.language.tr(if self.expanded {
                        "mail.compose.hideCopies"
                    } else {
                        "mail.compose.showCopies"
                    }),
                    palette,
                    move |_, app| {
                        let _ = expand.update(app, |view, cx| {
                            view.expanded = !view.expanded;
                            cx.notify();
                        });
                    },
                )
                .flex_none()
                .debug_selector(|| "mail-compose-expand-addresses".into()),
            )
            .child(
                text_action(
                    "mail-compose-from",
                    self.language.tr("mail.compose.from"),
                    palette,
                    move |_, app| {
                        let _ = sender.update(app, |view, cx| {
                            if view.live.is_some() {
                                view.show_sender = !view.show_sender;
                            } else {
                                view.sender_index = 1 - view.sender_index;
                            }
                            cx.notify();
                        });
                    },
                )
                .flex_none()
                .tooltip(move |_, cx| {
                    crate::gpui_client::ui::popup::tooltip(
                        palette,
                        sender_address.clone().into(),
                        cx,
                    )
                })
                .debug_selector(|| "mail-compose-from".into()),
            )
            .child(
                text_action(
                    "mail-compose-focus-to",
                    self.language.tr("mail.compose.to"),
                    palette,
                    move |window, app| recipient.read(app).focus(window),
                )
                .flex_none(),
            )
    }
}

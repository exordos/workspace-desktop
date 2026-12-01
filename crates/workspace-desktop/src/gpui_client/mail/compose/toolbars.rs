//! Рисует панели вставки и форматирования из макета и подключает доступные команды.

use gpui::Div;

use super::*;

impl MailCompose {
    /// Показывает скрепку и остальные способы вставить содержимое письма.
    pub(super) fn insert_row(&self, palette: Palette, cx: &mut Context<Self>) -> Div {
        let add = cx.weak_entity();
        let editor = self.body.clone();
        let demo = self.live.is_none();
        let unavailable = self.language.tr("mail.compose.insertUnavailable");
        let mut insert = div()
            .id("mail-compose-insert-row")
            .debug_selector(|| "mail-compose-insert-row".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(12.))
            .child(
                icon_button(
                    "mail-compose-add-attachment",
                    Icon::MailComposeAttach,
                    self.language.tr(if demo {
                        "mail.compose.addTestFile"
                    } else {
                        "mail.attachments.choose"
                    }),
                    self.fields_editable() && !self.attachment_upload_busy(),
                    palette,
                    move |_, app| {
                        let _ = add.update(app, |view, cx| {
                            if view.live.is_some() {
                                cx.emit(ComposeEvent::AttachFiles);
                            } else {
                                let id = view.next_attachment;
                                view.next_attachment += 1;
                                view.attachments.push(Attachment {
                                    id,
                                    name: format!("document-{id}.pdf"),
                                    failed: id % 2 == 0,
                                });
                                cx.notify();
                            }
                        });
                    },
                )
                .debug_selector(|| "mail-compose-add-attachment".into()),
            )
            .child(icon_button(
                "mail-compose-insert-link",
                Icon::MailComposeLink,
                if demo {
                    self.language.tr("mail.compose.link")
                } else {
                    unavailable
                },
                demo,
                palette,
                move |_, app| {
                    editor.update(app, |editor, cx| editor.apply_format(Format::Link, cx));
                },
            ));
        for (index, icon) in [
            Icon::MailComposeDrive,
            Icon::MailComposeCalendarAdd,
            Icon::MailComposeEmoji,
            Icon::MailComposeMention,
            Icon::MailComposeImages,
            Icon::MailComposeInkPen,
            Icon::MailComposeSchedule,
        ]
        .into_iter()
        .enumerate()
        {
            insert = insert.child(icon_button(
                ("mail-compose-insert-unavailable", index),
                icon,
                unavailable,
                false,
                palette,
                |_, _| {},
            ));
        }
        div()
            .border_t_1()
            .border_color(palette.border)
            .pt(px(11.))
            .child(insert)
    }

    /// Сохраняет порядок команд из Figma, доступных для текста галереи.
    pub(super) fn format_row(&self, palette: Palette) -> Div {
        let demo = self.live.is_none();
        let unavailable = self.language.tr("mail.compose.insertUnavailable");
        let mut formats = div()
            .id("mail-compose-format-row")
            .debug_selector(|| "mail-compose-format-row".into())
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_y(px(8.))
            .w_full()
            .min_h(px(24.));
        for (index, (icon, format, dropdown)) in [
            (Some(Icon::MailComposeFormatSize), None, true),
            (None, None, true),
            (Some(Icon::MailComposeBold), Some(Format::Bold), false),
            (Some(Icon::MailComposeItalic), Some(Format::Italic), false),
            (Some(Icon::MailComposeUnderline), None, false),
            (Some(Icon::MailComposeStrike), Some(Format::Strike), false),
            (Some(Icon::MailComposeColor), None, true),
            (None, None, false),
            (Some(Icon::MailComposeAlignCenter), None, true),
            (Some(Icon::MailComposeIndentDecrease), None, false),
            (Some(Icon::MailComposeIndentIncrease), None, false),
            (
                Some(Icon::MailComposeNumbered),
                Some(Format::NumberedList),
                false,
            ),
            (
                Some(Icon::MailComposeBulleted),
                Some(Format::BulletedList),
                false,
            ),
            (None, None, false),
            (Some(Icon::MailComposeQuote), Some(Format::Quote), false),
            (Some(Icon::MailComposeCode), Some(Format::CodeBlock), false),
            (Some(Icon::MailComposeFunction), None, false),
            (None, None, false),
            (Some(Icon::MailComposePoll), None, false),
            (Some(Icon::MailComposeChecklist), None, false),
        ]
        .into_iter()
        .enumerate()
        {
            if icon.is_none() && !dropdown {
                formats = formats.child(div().flex_none().w(px(1.)).h(px(24.)).bg(palette.border));
                continue;
            }
            let editor = self.body.clone();
            let format = format.filter(|_| demo);
            let title = match format {
                Some(Format::Bold) => self.language.tr("mail.compose.bold"),
                Some(Format::Italic) => self.language.tr("mail.compose.italic"),
                Some(Format::Strike) => self.language.tr("mail.compose.strike"),
                Some(Format::NumberedList) => self.language.tr("mail.compose.numbered"),
                Some(Format::BulletedList) => self.language.tr("mail.compose.bullets"),
                Some(Format::Quote) => self.language.tr("mail.compose.quote"),
                Some(Format::CodeBlock) => self.language.tr("mail.compose.code"),
                _ => unavailable,
            };
            let mut item = div().flex().flex_none().items_center().h(px(24.));
            if let Some(icon) = icon {
                item = item.child(
                    icon_button(
                        ("mail-compose-format", index),
                        icon,
                        title,
                        format.is_some(),
                        palette,
                        move |_, app| {
                            if let Some(format) = format {
                                editor.update(app, |editor, cx| editor.apply_format(format, cx));
                            }
                        },
                    )
                    .when(index == 2, |button| {
                        button.debug_selector(|| "mail-compose-format-bold".into())
                    }),
                );
            } else {
                item = item.child(
                    div()
                        .id("mail-compose-font-size-value")
                        .w(px(24.))
                        .text_size(px(14.))
                        .text_color(palette.icon)
                        .child("15")
                        .tooltip(move |_, cx| {
                            crate::gpui_client::ui::popup::tooltip(palette, unavailable.into(), cx)
                        }),
                );
            }
            if dropdown {
                item = item.child(icon_button(
                    ("mail-compose-format-menu", index),
                    Icon::MailComposeArrowDown,
                    unavailable,
                    false,
                    palette,
                    |_, _| {},
                ));
            }
            formats = formats.child(item);
        }
        div()
            .border_t_1()
            .border_color(palette.border)
            .pt(px(11.))
            .child(formats)
    }
}

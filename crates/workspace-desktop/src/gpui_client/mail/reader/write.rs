//! Рисует доступные команды над письмом и передаёт их рабочей странице.

use super::*;
use crate::gpui_client::ui::ButtonAppearance;
use uuid::Uuid;
use workspace_core::mail::MessageAction;

/// Снимок доступных действий для текущей карточки.
#[derive(Default)]
pub(in crate::gpui_client::mail) struct ReaderActions {
    pub folders: Vec<(Uuid, String)>, // UUID и подпись каждой допустимой папки.
    pub archive: Option<Uuid>,        // Физический архив того же ящика.
    pub trash: Option<MessageAction>, // Корзина или восстановление для текущей папки.
    pub delete: bool,                 // Можно открыть подтверждение окончательного удаления.
    pub verify_delete: bool,          // Прежнее удаление нужно проверить по тому же UUID.
    pub disabled: bool,               // Идёт команда или неизвестен её итог.
    pub status: Option<&'static str>, // Ключ сообщения о ходе или ошибке команды.
    pub retry: bool,                  // Можно проверить и повторить исходное действие.
    pub delivery: Option<&'static str>, // Подтверждённый статус отправки исходящего письма.
}

impl MailReader {
    /// Принимает снимок флагов и доступных действий без замены текста письма.
    pub(in crate::gpui_client::mail) fn set_actions(
        &mut self,
        read: bool,
        starred: bool,
        actions: ReaderActions,
        cx: &mut Context<Self>,
    ) {
        if let Some(message) = &mut self.message {
            message.read = read;
            message.starred = starred;
        }
        if actions.disabled || actions.folders.is_empty() {
            self.move_open = false;
        }
        self.actions = actions;
        cx.notify();
    }

    /// Показывает подтверждённые флаги и кнопку переноса, если есть назначения.
    pub(super) fn live_toolbar(
        &self,
        palette: Palette,
        message: &ReaderMessage,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut bar = div().flex().flex_wrap().gap(px(8.));
        for (focus, id, key, icon, action) in [
            (
                1,
                "reader-read",
                if message.read {
                    "mail.reader.unread"
                } else {
                    "mail.reader.read"
                },
                Icon::Envelope,
                MessageAction::Read(!message.read),
            ),
            (
                2,
                "reader-star",
                if message.starred {
                    "mail.reader.unstar"
                } else {
                    "mail.reader.star"
                },
                if message.starred {
                    Icon::Star
                } else {
                    Icon::MailStar
                },
                MessageAction::Star(!message.starred),
            ),
        ] {
            let reader = cx.weak_entity();
            let title = self.language.tr(key);
            let mut button = Button::new(id, "");
            button.icon = Some(icon);
            button.disabled = self.actions.disabled;
            bar = bar.child(
                button
                    .render_with_icon_size(
                        palette,
                        Some(&self.focus[focus]),
                        px(28.),
                        move |_, app| {
                            let _ =
                                reader.update(app, |_, cx| cx.emit(ReaderEvent::Change(action)));
                        },
                    )
                    .size(px(40.))
                    .debug_selector(move || id.into())
                    .tooltip(move |_, app| tooltip(palette, title.into(), app)),
            );
        }
        if !self.actions.folders.is_empty() {
            let reader = cx.weak_entity();
            let mut button = Button::new("reader-move", self.language.tr("mail.page.move"));
            button.icon = Some(Icon::Folder);
            button.disabled = self.actions.disabled;
            bar = bar.child(
                button
                    .render(palette, Some(&self.focus[3]), move |_, app| {
                        let _ = reader.update(app, |reader, cx| {
                            reader.move_open = !reader.move_open;
                            cx.notify();
                        });
                    })
                    .debug_selector(|| "reader-move".into()),
            );
        }
        let archive = self.actions.archive.map(MessageAction::Move);
        let restore = matches!(self.actions.trash, Some(MessageAction::Restore(_)));
        for (focus, id, key, icon, action) in [
            (
                16,
                "reader-archive",
                "mail.reader.archive",
                Icon::MailInventory,
                archive,
            ),
            if restore {
                (
                    17,
                    "reader-restore",
                    "mail.page.restoreMessage",
                    Icon::MailInbox,
                    self.actions.trash,
                )
            } else {
                (
                    17,
                    "reader-trash",
                    "mail.page.trashMessage",
                    Icon::MailDelete,
                    self.actions.trash,
                )
            },
        ] {
            let Some(action) = action else { continue };
            let reader = cx.weak_entity();
            let mut button = Button::new(id, self.language.tr(key));
            button.icon = Some(icon);
            button.disabled = self.actions.disabled;
            bar = bar.child(
                button
                    .render(palette, Some(&self.focus[focus]), move |_, app| {
                        let _ = reader.update(app, |_, cx| cx.emit(ReaderEvent::Change(action)));
                    })
                    .debug_selector(move || id.into()),
            );
        }
        if self.actions.delete
            && let Ok(id) = message.id.parse()
        {
            let reader = cx.weak_entity();
            let key = if self.actions.verify_delete {
                "mail.page.verifyDeletion"
            } else {
                "mail.page.deleteForever"
            };
            let mut button = Button::new("reader-delete-forever", self.language.tr(key));
            button.icon = Some(Icon::MailDelete);
            bar = bar.child(
                button
                    .render(palette, Some(&self.focus[18]), move |_, app| {
                        let _ =
                            reader.update(app, |_, cx| cx.emit(ReaderEvent::PermanentDelete(id)));
                    })
                    .debug_selector(|| "reader-delete-forever".into()),
            );
        }
        bar.child(self.reply_actions(
            palette,
            ["reader-reply", "reader-reply-all", "reader-forward"],
            7,
            cx,
        ))
    }

    /// Показывает список допустимых папок и отправляет UUID выбранной.
    pub(super) fn live_move_menu(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        if !self.move_open {
            return None;
        }
        let reader = cx.weak_entity();
        let mut menu = div()
            .id("reader-move-menu")
            .debug_selector(|| "reader-move-menu".into())
            .max_h(px(180.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.))
            .p(px(4.))
            .rounded(px(8.))
            .bg(palette.surface)
            .on_key_down(move |event: &gpui::KeyDownEvent, window, app| {
                if event.keystroke.key == "escape" {
                    let _ = reader.update(app, |reader, cx| {
                        reader.move_open = false;
                        window.focus(&reader.focus[3]);
                        cx.notify();
                    });
                }
            });
        for (id, title) in &self.actions.folders {
            let id = *id;
            let reader = cx.weak_entity();
            let mut button = Button::new(
                gpui::SharedString::from(format!("reader-move-{id}")),
                title.clone(),
            );
            button.appearance = ButtonAppearance::Ghost;
            menu = menu.child(
                button
                    .render(palette, None, move |_, app| {
                        let _ = reader.update(app, |reader, cx| {
                            reader.move_open = false;
                            cx.emit(ReaderEvent::Change(MessageAction::Move(id)));
                            cx.notify();
                        });
                    })
                    .justify_start()
                    .debug_selector(move || format!("reader-move-{id}").into()),
            );
        }
        Some(menu)
    }

    /// Показывает результат команды рядом с письмом, сохраняя доступ к тексту.
    pub(super) fn live_status(&self, palette: Palette, cx: &mut Context<Self>) -> Option<Div> {
        let key = self.actions.status.or(self.actions.delivery)?;
        let reader = cx.weak_entity();
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    label(palette, TextRole::Label, self.language.tr(key))
                        .debug_selector(|| "reader-change-status".into()),
                )
                .when(self.actions.retry, |row| {
                    row.child(
                        Button::new("reader-change-retry", self.language.tr("mail.reader.retry"))
                            .render(palette, Some(&self.focus[4]), move |_, app| {
                                let _ =
                                    reader.update(app, |_, cx| cx.emit(ReaderEvent::RetryChange));
                            })
                            .debug_selector(|| "reader-change-retry".into()),
                    )
                }),
        )
    }
}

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

    /// Раскладывает доступные серверные действия по двум группам.
    pub(super) fn live_actions(
        &self,
        mut left: Div,
        palette: Palette,
        message: &ReaderMessage,
        cx: &mut Context<Self>,
    ) -> (Div, Div) {
        let restore = matches!(self.actions.trash, Some(MessageAction::Restore(_)));
        let mut right = action_group();
        for (focus, id, key, icon, action) in [
            (
                16,
                "reader-archive",
                "mail.reader.archive",
                Icon::MailInventory,
                self.actions.archive.map(MessageAction::Move),
            ),
            (
                1,
                "reader-read",
                if message.read {
                    "mail.reader.unread"
                } else {
                    "mail.reader.read"
                },
                Icon::Envelope,
                Some(MessageAction::Read(!message.read)),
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
                Some(MessageAction::Star(!message.starred)),
            ),
        ] {
            let Some(action) = action else { continue };
            let reader = cx.weak_entity();
            let button = action_button(
                id,
                palette,
                icon,
                self.language.tr(key),
                Some(&self.focus[focus]),
                (!self.actions.disabled).then_some(move |_: &mut Window, app: &mut App| {
                    let _ = reader.update(app, |_, cx| cx.emit(ReaderEvent::Change(action)));
                }),
            )
            .debug_selector(move || id.into())
            .when(matches!(action, MessageAction::Read(false)), |button| {
                with_unread_dot(button, palette, !self.actions.disabled)
            });
            if matches!(action, MessageAction::Star(_)) {
                right = right.child(button);
            } else {
                left = left.child(button);
            }
        }
        if !self.actions.folders.is_empty() {
            let reader = cx.weak_entity();
            left = left.child(
                action_button(
                    "reader-move",
                    palette,
                    Icon::Folder,
                    self.language.tr("mail.page.move"),
                    Some(&self.focus[3]),
                    (!self.actions.disabled).then_some(move |_: &mut Window, app: &mut App| {
                        let _ = reader.update(app, |reader, cx| {
                            reader.move_open = !reader.move_open;
                            cx.notify();
                        });
                    }),
                )
                .debug_selector(|| "reader-move".into()),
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
            left = left.child(
                action_button(
                    "reader-delete-forever",
                    palette,
                    Icon::MailDelete,
                    self.language.tr(key),
                    Some(&self.focus[18]),
                    Some(move |_: &mut Window, app: &mut App| {
                        let _ =
                            reader.update(app, |_, cx| cx.emit(ReaderEvent::PermanentDelete(id)));
                    }),
                )
                .debug_selector(|| "reader-delete-forever".into()),
            );
        }
        (left, right)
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
                .flex_none()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(
                    label(palette, TextRole::Label, self.language.tr(key))
                        .min_w_0()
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

//! Показывает команды архива и корзины и подтверждает окончательное удаление письма.

use gpui::{Div, Window, div, prelude::*};
use workspace_core::mail::{DeliveryStatus, can_move_message};

use crate::gpui_client::ui::{Button, ButtonAppearance, Palette, TextRole, label};

use super::*;

/// Фиксирует письмо и исходную корзину в момент подтверждения.
#[derive(Clone, Copy, PartialEq, Eq)]
struct DeleteTarget {
    id: Uuid,     // Письмо, показанное в подтверждении.
    folder: Uuid, // Физическая корзина, из которой разрешено удаление.
}

/// Состояние одной ожидающей или завершившейся ошибкой команды удаления.
enum Deleting {
    Pending,         // Команда уже ушла в рабочую очередь.
    Failed(Problem), // Письмо осталось доступно или итог ещё нужно проверить.
}

/// Хранит диалог и точное назначение операции, пока действует эта страница.
pub(super) struct Trash {
    confirmation: Option<DeleteTarget>, // Открытый запрос разрешения на удаление.
    changes: HashMap<Uuid, (Uuid, Deleting)>, // Корзина и результат каждого ещё не сверенного удаления.
    confirm_focus: FocusHandle,               // Фокус необратимой команды.
    cancel_focus: FocusHandle,                // Начальный фокус в диалоге.
    previous_focus: Option<FocusHandle>,      // Кнопка, куда нужно вернуться при закрытии.
    modal: bool,                              // Была ли отрисована панель подтверждения.
}

impl Trash {
    /// Готовит пустое состояние подтверждения для одного входа.
    pub(super) fn new(cx: &mut Context<LiveMail>) -> Self {
        Self {
            confirmation: None,
            changes: HashMap::new(),
            confirm_focus: cx.focus_handle().tab_stop(true),
            cancel_focus: cx.focus_handle().tab_stop(true),
            previous_focus: None,
            modal: false,
        }
    }

    /// Возвращает подпись активного удаления, если окно сейчас читает это письмо.
    pub(super) fn status(&self, id: Uuid) -> Option<&'static str> {
        match self.changes.get(&id).map(|(_, state)| state) {
            Some(Deleting::Pending) => Some("mail.page.deletingMessage"),
            Some(Deleting::Failed(problem)) => Some(problem.key()),
            None => None,
        }
    }

    /// Показывает, что результат прежнего удаления нужно сверить по тому же UUID.
    pub(super) fn unknown(&self, id: Uuid) -> bool {
        matches!(
            self.changes.get(&id),
            Some((_, Deleting::Failed(Problem::Unknown)))
        )
    }

    /// Указывает, что удаление уже выполняется и менять письмо пока нельзя.
    pub(super) fn pending(&self, id: Uuid) -> bool {
        matches!(self.changes.get(&id), Some((_, Deleting::Pending)))
    }
}

impl LiveMail {
    /// Проверяет ограничение отдельной команды или ещё не сверенного удаления.
    pub(super) fn message_write_blocked(&self, id: Uuid) -> bool {
        self.changes.message_write_blocked(id) || self.trash.pending(id) || self.trash.unknown(id)
    }

    /// Находит назначение быстрого архива и действие для подтверждённой папки письма.
    pub(super) fn trash_actions(
        &self,
        message: &MessageSummary,
    ) -> (Option<Uuid>, Option<MessageAction>, bool) {
        let folders = || {
            self.groups
                .iter()
                .flat_map(|group| &group.folders)
                .map(|row| &row.data)
        };
        let in_trash = folders()
            .any(|folder| folder.id == message.folder_id && folder.kind == FolderKind::Trash);
        let queued = message.delivery_status == DeliveryStatus::Queued;
        if in_trash {
            return (
                None,
                (!queued).then_some(MessageAction::Restore(message.folder_id)),
                !queued,
            );
        }
        let archive = folders()
            .find(|folder| folder.kind == FolderKind::Archive && can_move_message(message, folder))
            .map(|folder| folder.id);
        let trash = (!queued
            && folders().any(|folder| {
                folder.kind == FolderKind::Trash && can_move_message(message, folder)
            }))
        .then_some(MessageAction::Trash(message.folder_id));
        (archive, trash, false)
    }

    /// Снимает неизвестный исход удаления, если сервер подтверждает перемещение письма.
    pub(super) fn reconcile_delete_location(&mut self, message: &MessageSummary) {
        if self
            .trash
            .confirmation
            .is_some_and(|target| target.id == message.id && target.folder != message.folder_id)
        {
            self.cancel_delete_confirmation();
            self.focus_reader = true;
        }
        if self
            .trash
            .changes
            .get(&message.id)
            .is_some_and(|(folder, state)| {
                *folder != message.folder_id && matches!(state, Deleting::Failed(_))
            })
        {
            self.trash.changes.remove(&message.id);
        }
    }

    /// Предлагает удалить письмо только из подтверждённой серверной корзины.
    pub(super) fn open_delete_confirmation(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(message) = self
            .reading
            .as_ref()
            .and_then(|reading| reading.summary.as_ref())
        else {
            return;
        };
        if message.id != id
            || !self.trash_actions(message).2
            || self.changes.message_write_blocked(id)
            || self.trash.pending(id)
        {
            return;
        }
        self.trash.confirmation = Some(DeleteTarget {
            id: message.id,
            folder: message.folder_id,
        });
        cx.notify();
    }

    /// Закрывает подтверждение при смене письма, папки или явной отмене.
    pub(super) fn cancel_delete_confirmation(&mut self) -> bool {
        self.trash.confirmation.take().is_some()
    }

    /// Сверяет выбранное письмо с подтверждением перед передачей команды Core.
    fn delete_confirmed_message(&mut self, target: DeleteTarget, cx: &mut Context<Self>) {
        if self.trash.confirmation != Some(target) {
            return;
        }
        self.cancel_delete_confirmation();
        cx.notify();
        let Some(message) = self
            .reading
            .as_ref()
            .and_then(|reading| reading.summary.as_ref())
        else {
            return;
        };
        if message.id != target.id
            || message.folder_id != target.folder
            || !self.trash_actions(message).2
            || self.changes.message_write_blocked(target.id)
            || self.trash.pending(target.id)
        {
            return;
        }
        self.trash
            .changes
            .insert(target.id, (target.folder, Deleting::Pending));
        self.update_reader_controls(cx);
        let runtime = self.runtime.clone();
        let change = self.change_event(Some(target.id));
        cx.spawn(async move |view, cx| {
            let reply = runtime
                .write_mail(
                    change,
                    move |mail, AccountSession { owner, generation }| async move {
                        mail.delete_trashed_message(&owner, generation, target.id, target.folder)
                            .await
                    },
                )
                .await;
            let _ = view.update(cx, |page, cx| {
                match Problem::result(reply) {
                    Ok(()) => {
                        page.trash.changes.remove(&target.id);
                        page.rows.retain(|row| row.data.id != target.id);
                        page.row_ids.remove(&target.id);
                        page.retain_visible_bulk_selection();
                        if page
                            .reading
                            .as_ref()
                            .is_some_and(|reading| reading.id == target.id)
                        {
                            page.close_reader(true, cx);
                        }
                    }
                    Err(problem) => {
                        page.trash
                            .changes
                            .insert(target.id, (target.folder, Deleting::Failed(problem)));
                        page.update_reader_controls(cx);
                        if matches!(problem, Problem::Conflict | Problem::Invalid) {
                            page.refresh_open_message(target.id, true, cx);
                        }
                    }
                }
                page.refresh_folders(cx);
                page.load_list(ListRequest::Refresh, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Ставит фокус на отмену и восстанавливает прежний фокус после закрытия.
    pub(super) fn sync_delete_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let visible = self.trash.confirmation.is_some();
        if visible && !self.trash.modal {
            self.trash.previous_focus = window.focused(cx);
            window.focus(&self.trash.cancel_focus);
        } else if !visible && self.trash.modal {
            let previous = self.trash.previous_focus.take();
            let focused = window.focused(cx);
            if (focused.as_ref() == Some(&self.trash.cancel_focus)
                || focused.as_ref() == Some(&self.trash.confirm_focus))
                && let Some(focus) = previous
            {
                window.focus(&focus);
            }
        }
        self.trash.modal = visible;
    }

    /// Показывает отдельный слой подтверждения для сохранённых UUID письма и корзины.
    pub(super) fn delete_confirmation(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let target = self.trash.confirmation?;
        let message = self
            .reading
            .as_ref()?
            .summary
            .as_ref()
            .filter(|message| message.id == target.id && message.folder_id == target.folder)?;
        let subject = if message.subject.is_empty() {
            self.language.tr("mail.page.noSubject")
        } else {
            &message.subject
        };
        let view = cx.weak_entity();
        let cancel = move |app: &mut gpui::App| {
            let _ = view.update(app, |page, cx| {
                page.cancel_delete_confirmation();
                cx.notify();
            });
        };
        let escape = cancel.clone();
        let view = cx.weak_entity();
        let mut delete = Button::new(
            "mail-delete-confirm",
            self.language.tr("mail.page.deleteForever"),
        );
        delete.appearance = ButtonAppearance::Primary;
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(12.))
                .bg(gpui::black().opacity(0.28))
                .occlude()
                .child(
                    div()
                        .id("mail-delete-dialog")
                        .max_w(px(480.))
                        .p(px(20.))
                        .rounded(px(12.))
                        .bg(palette.surface)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .capture_key_down(move |event: &gpui::KeyDownEvent, _, app| {
                            if event.keystroke.key == "escape" {
                                escape(app);
                                app.stop_propagation();
                            }
                        })
                        .child(label(
                            palette,
                            TextRole::Body,
                            self.language.tr("mail.page.confirmDeleteForever"),
                        ))
                        .child(label(palette, TextRole::Heading, subject.to_owned()).truncate())
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    Button::new(
                                        "mail-delete-cancel",
                                        self.language.tr("mail.inbox.cancel"),
                                    )
                                    .render(
                                        palette,
                                        Some(&self.trash.cancel_focus),
                                        move |_, app| cancel(app),
                                    )
                                    .debug_selector(|| "mail-delete-cancel".into()),
                                )
                                .child(
                                    delete
                                        .render(
                                            palette,
                                            Some(&self.trash.confirm_focus),
                                            move |_, app| {
                                                let _ = view.update(app, |page, cx| {
                                                    page.delete_confirmed_message(target, cx)
                                                });
                                            },
                                        )
                                        .debug_selector(|| "mail-delete-confirm".into()),
                                ),
                        ),
                ),
        )
    }
}

//! Связывает одну форму подключения с Core и обновляет список ящиков.
//! Сохраняет UUID и несекретные поля попытки для проверки потерянного ответа.

mod view;

use gpui::{Subscription, Window};
use workspace_core::mail::ConnectMailbox;
#[cfg(all(test, feature = "gpui-test"))]
use workspace_core::mail::MailboxStatus;

use crate::gpui_client::runtime::MailboxAttempt;

use super::{mailbox_form::*, *};

const UNKNOWN_RESULT: &str = "mail.mailboxForm.unknownResult";

/// Данные открытой формы и последней попытки подключения.
pub(super) struct Connections {
    form: Option<OpenForm>,               // Открытая форма подключения.
    closing: Option<Entity<MailboxForm>>, // Форма, которой надо вернуть фокус.
    connect_focus: FocusHandle,           // Кнопка открытия формы.
}

/// Состояние диалога, которому разрешено применить ответ.
struct OpenForm {
    entity: Entity<MailboxForm>,     // Диалог с временным паролем.
    attempt: Option<MailboxAttempt>, // Данные для безопасной сверки после тайм-аута.
    pending: bool,                   // Запрос или сверка выполняется.
    _events: Subscription,           // Подписка существует, пока открыта форма.
}

impl Connections {
    /// Создаёт фокус кнопки подключения.
    pub(super) fn new(cx: &mut Context<LiveMail>) -> Self {
        Self {
            form: None,
            closing: None,
            connect_focus: cx.focus_handle().tab_stop(true),
        }
    }
}

impl LiveMail {
    /// Возвращает статус адреса из состояния, которое реально отрисовано.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_mailbox_status(
        &self,
        address: &str,
    ) -> Option<MailboxStatus> {
        self.groups.iter().find_map(|group| match &group.source {
            GroupSource::External(mailbox) if mailbox.address.as_deref() == Some(address) => {
                Some(mailbox.status)
            }
            _ => None,
        })
    }

    /// Проверяет, осталась ли форма открыта после сверки в тестовом окне.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_mailbox_form_open(&self) -> bool {
        self.connections.form.is_some()
    }

    /// Проверяет завершение чтения пустого каталога в UI сценариях.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_empty_directory(&self) -> bool {
        matches!(self.directory, Load::Ready)
            && self.folder.is_none()
            && !self
                .groups
                .iter()
                .any(|group| matches!(group.source, GroupSource::External(_)))
    }

    /// Открывает форму подключения из пустого экрана или боковой панели.
    fn open_connect_form(&mut self, cx: &mut Context<Self>) {
        if self.connections.form.is_some() {
            return;
        }
        let attempt = self.runtime.mailbox_attempt(&self.session);
        let form = cx.new(|cx| {
            let mut form = MailboxForm::new(
                self.language,
                Some(self.connections.connect_focus.clone()),
                cx,
            );
            if let Some(attempt) = &attempt {
                form.restore_attempt(attempt, UNKNOWN_RESULT, cx);
            }
            form
        });
        let events = cx.subscribe(&form, |page, _, event, cx| {
            page.mailbox_form_event(event, cx)
        });
        self.connections.form = Some(OpenForm {
            entity: form,
            attempt,
            pending: false,
            _events: events,
        });
        cx.notify();
    }

    /// Передаёт подключение или сверку в рабочую очередь.
    fn mailbox_form_event(&mut self, event: &MailboxFormEvent, cx: &mut Context<Self>) {
        if matches!(event, MailboxFormEvent::Cancel) {
            self.close_mailbox_form(cx);
            return;
        }
        let Some(form) = self.connections.form.as_mut().filter(|form| !form.pending) else {
            return;
        };
        let retry = form.attempt.is_some();
        let (attempt, request) = match event {
            MailboxFormEvent::Connect(fields) => {
                let attempt = form.attempt.clone().unwrap_or_else(|| MailboxAttempt {
                    id: Uuid::new_v4(),
                    email: fields.email.clone(),
                    username: fields.username.clone(),
                    imap: fields.imap.clone(),
                    smtp: fields.smtp.clone(),
                });
                let request = ConnectMailbox {
                    id: attempt.id,
                    email: attempt.email.clone(),
                    username: attempt.username.clone(),
                    password: fields.password.clone(),
                    imap: attempt.imap.clone(),
                    smtp: attempt.smtp.clone(),
                };
                (attempt, Some(request))
            }
            MailboxFormEvent::CheckStatus => {
                let Some(attempt) = form.attempt.clone() else {
                    return;
                };
                (attempt, None)
            }
            MailboxFormEvent::Cancel => return,
        };
        form.attempt = Some(attempt.clone());
        form.pending = true;
        form.entity.update(cx, |form, cx| {
            form.set_state(MailboxFormState::Pending, cx);
            form.clear_secret(cx);
        });
        let id = form.entity.entity_id();
        let runtime = self.runtime.clone();
        let change = self.change_event(None);
        cx.spawn(async move |view, cx| {
            let reply = runtime.write_mailbox(change, attempt, request, retry).await;
            let _ = view.update(cx, |page, cx| {
                page.finish_mailbox_form(id, retry, reply, cx)
            });
        })
        .detach();
    }

    /// Применяет ответ только к открытой форме и обновляет каталог.
    fn finish_mailbox_form(
        &mut self,
        id: gpui::EntityId,
        retry: bool,
        result: Result<Result<Mailbox, MailError>, RequestError>,
        cx: &mut Context<Self>,
    ) {
        let saved = self.runtime.mailbox_attempt(&self.session);
        let Some(form) = self
            .connections
            .form
            .as_mut()
            .filter(|form| form.entity.entity_id() == id)
        else {
            if matches!(result, Ok(Ok(_))) {
                self.refresh_folder_snapshot(true, cx);
            }
            return;
        };
        form.pending = false;
        match Problem::result(result) {
            Ok(mailbox) => {
                self.apply_mailbox_reply(mailbox, cx);
                self.close_mailbox_form(cx);
                self.refresh_folder_snapshot(true, cx);
            }
            Err(problem) => {
                let key = match problem {
                    Problem::Forbidden => "mail.mailboxForm.forbidden",
                    Problem::Invalid | Problem::Conflict => "mail.mailboxForm.invalidSettings",
                    Problem::Unknown => UNKNOWN_RESULT,
                    _ if retry => UNKNOWN_RESULT,
                    _ => "mail.mailboxForm.requestFailed",
                };
                // Отказ повторной команды ничего не говорит об исходном POST.
                form.attempt = saved.or_else(|| {
                    (retry && problem != Problem::Conflict)
                        .then(|| form.attempt.take())
                        .flatten()
                });
                form.entity.update(cx, |entity, cx| {
                    if let Some(attempt) = &form.attempt {
                        entity.restore_attempt(attempt, key, cx);
                    } else {
                        entity.set_state(MailboxFormState::Failed(key), cx);
                    }
                });
            }
        }
        cx.notify();
    }

    /// Добавляет подтверждённый ящик до полной загрузки его папок и состояния.
    fn apply_mailbox_reply(&mut self, mailbox: Mailbox, cx: &mut Context<Self>) {
        let position = self.groups.iter().position(
            |group| matches!(&group.source, GroupSource::External(old) if old.id == mailbox.id),
        );
        if let Some(position) = position {
            self.groups[position].source = GroupSource::External(mailbox);
        } else {
            let position = self
                .groups
                .iter()
                .position(|group| !matches!(group.source, GroupSource::External(_)))
                .unwrap_or(self.groups.len());
            self.groups.insert(
                position,
                Group::new(GroupSource::External(mailbox), Vec::new(), cx),
            );
        }
    }

    /// Закрывает форму и стирает временный пароль.
    fn close_mailbox_form(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = self.connections.form.take() {
            form.entity.update(cx, |form, cx| form.clear_secret(cx));
            self.connections.closing = Some(form.entity);
        }
        cx.notify();
    }

    /// Стирает пароль перед закрытием страницы или сменой сессии.
    pub(in crate::gpui_client) fn clear_mailbox_secret(&self, cx: &mut Context<Self>) {
        if let Some(form) = &self.connections.form {
            form.entity.update(cx, |form, cx| form.clear_secret(cx));
        }
    }

    /// Обновляет язык формы без потери введённых настроек.
    pub(super) fn localize_mailbox_form(&self, cx: &mut Context<Self>) {
        if let Some(form) = &self.connections.form {
            form.entity
                .update(cx, |form, cx| form.set_language(self.language, cx));
        }
    }

    /// Возвращает фокус после закрытия диалога.
    pub(super) fn sync_connection_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = self.connections.closing.take() {
            form.update(cx, |form, cx| form.close(window, cx));
        }
    }
}

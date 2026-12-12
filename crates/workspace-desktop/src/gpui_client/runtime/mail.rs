//! Проводит команды записи почты через рабочую очередь до завершения и сообщает об изменении окну.

use std::{
    collections::HashMap,
    future::Future,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use tokio::sync::broadcast;
use uuid::Uuid;
use workspace_core::mail::{
    ConnectMailbox, MailClient, MailError, Mailbox, MailboxConnection, MailboxEndpoint,
};

use super::{AccountSession, RequestError, RuntimeClient};

/// Указывает, какие открытые данные могли измениться после команды.
#[derive(Clone)]
pub(in crate::gpui_client) struct MailChange {
    pub session: AccountSession, // Только этот вход имеет право перечитать данные.
    pub page: Uuid,              // Исходная страница получит результат прямо от команды.
    pub mailboxes: bool,         // Нужно перечитать каталог внешних подключений.
    pub message: Option<Uuid>,   // Затронутое письмо или None при создании папки.
}

/// Публичные настройки одного запроса подключения, которые можно сверить повторно.
#[derive(Clone)]
pub(in crate::gpui_client) struct MailboxAttempt {
    pub id: Uuid,                 // UUID исходного POST.
    pub email: String,            // Адрес из исходной формы.
    pub username: Option<String>, // Если отсутствует, используется адрес.
    pub imap: MailboxEndpoint,    // Настройки входящего сервера.
    pub smtp: MailboxEndpoint,    // Настройки исходящего сервера.
}

impl MailboxAttempt {
    /// Даёт Core настройки для сверки и не содержит пароля.
    fn connection(&self) -> MailboxConnection<'_> {
        MailboxConnection {
            id: self.id,
            email: &self.email,
            username: self.username.as_deref(),
            imap: &self.imap,
            smtp: &self.smtp,
        }
    }
}

/// Хранит максимум одну незавершённую попытку на вход в аккаунт.
#[derive(Clone, Default)]
pub(super) struct MailboxAttempts(Arc<Mutex<HashMap<AccountSession, InFlightMailbox>>>);

/// Следит за исходом попытки, даже если исходный экран уже закрыт.
struct InFlightMailbox {
    attempt: MailboxAttempt, // Настройки и UUID для продолжения.
    busy: bool,              // Запрос или сверка в рабочем потоке.
}

impl RuntimeClient {
    /// Возвращает несекретные данные попытки только для текущего входа.
    pub(in crate::gpui_client) fn mailbox_attempt(
        &self,
        session: &AccountSession,
    ) -> Option<MailboxAttempt> {
        self.mailbox_attempts
            .0
            .lock()
            .unwrap()
            .get(session)
            .map(|entry| entry.attempt.clone())
    }

    /// Выполняет запись или сверку и сохраняет неопределённый исход в рабочем потоке.
    pub(in crate::gpui_client) async fn write_mailbox(
        &self,
        mut change: MailChange,
        attempt: MailboxAttempt,
        request: Option<ConnectMailbox>,
        retry: bool,
    ) -> Result<Result<Mailbox, MailError>, RequestError> {
        change.mailboxes = true;
        let attempts = self.mailbox_attempts.clone();
        self.write_mail(change, move |mail, session| async move {
            let tracked = {
                let mut entries = attempts.0.lock().unwrap();
                match entries.get_mut(&session) {
                    Some(entry) if entry.busy || entry.attempt.id != attempt.id => {
                        return Err(MailError::Busy);
                    }
                    Some(entry) => {
                        entry.busy = true;
                        true
                    }
                    // Форма могла открыться до завершения исходной команды. В таком
                    // случае сверяем старый UUID, даже если пользователь нажал повтор.
                    None if retry => false,
                    None => {
                        entries.insert(
                            session.clone(),
                            InFlightMailbox {
                                attempt: attempt.clone(),
                                busy: true,
                            },
                        );
                        true
                    }
                }
            };
            let result = match request.filter(|_| tracked) {
                Some(request) => {
                    mail.connect_mailbox(&session.owner, session.generation, &request)
                        .await
                }
                None => {
                    mail.confirm_mailbox_connection(
                        &session.owner,
                        session.generation,
                        attempt.connection(),
                    )
                    .await
                }
            };
            if tracked {
                let mut entries = attempts.0.lock().unwrap();
                let resolved = result.is_ok() || matches!(result, Err(MailError::Conflict));
                if resolved || (!retry && !matches!(result, Err(MailError::UnknownWrite))) {
                    entries.remove(&session);
                } else if let Some(entry) = entries.get_mut(&session) {
                    entry.busy = false;
                }
            }
            result
        })
        .await
    }
}

impl RuntimeClient {
    /// Подписывает страницу на изменения, завершившиеся из другого экземпляра окна почты.
    pub(in crate::gpui_client) fn mail_changes(&self) -> broadcast::Receiver<MailChange> {
        self.mail_changes.subscribe()
    }

    /// Завершает начатую запись и сверку даже после ухода пользователя со страницы.
    pub(in crate::gpui_client) async fn write_mail<T, Fut>(
        &self,
        change: MailChange,
        write: impl FnOnce(MailClient, AccountSession) -> Fut + Send + 'static,
    ) -> Result<Result<T, MailError>, RequestError>
    where
        T: Send + 'static,
        Fut: Future<Output = Result<T, MailError>> + Send + 'static,
    {
        let changes = self.mail_changes.clone();
        let started = Arc::new(AtomicBool::new(false));
        let job_started = started.clone();
        let reply = self.enqueue(move |services, reply| async move {
            if reply.is_closed() {
                return;
            }
            job_started.store(true, Ordering::Release);
            let result = write(services.mail, change.session.clone()).await;
            if result.is_ok() || matches!(&result, Err(MailError::UnknownWrite)) {
                let _ = changes.send(change);
            }
            let _ = reply.send(result);
        })?;
        match reply.await {
            Ok(result) => Ok(result),
            Err(_) if started.load(Ordering::Acquire) => Ok(Err(MailError::UnknownWrite)),
            Err(_) => Err(RequestError::Stopped),
        }
    }
}

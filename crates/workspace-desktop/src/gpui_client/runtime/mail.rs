//! Проводит команды записи почты через рабочую очередь до завершения и сообщает об изменении окну.

use std::{
    future::Future,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use tokio::sync::broadcast;
use uuid::Uuid;
use workspace_core::mail::{MailClient, MailError};

use super::{AccountSession, RequestError, RuntimeClient};

/// Указывает, какие открытые данные могли измениться после команды.
#[derive(Clone)]
pub(in crate::gpui_client) struct MailChange {
    pub session: AccountSession, // Только этот вход имеет право перечитать данные.
    pub page: Uuid,              // Исходная страница получит результат прямо от команды.
    pub message: Option<Uuid>,   // Затронутое письмо или None при создании папки.
    pub mailboxes: bool,         // Нужно перечитать и подключения, и папки.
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

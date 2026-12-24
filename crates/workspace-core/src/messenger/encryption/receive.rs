//! Получает ответы на запросы ключей для выбранной сессии и отменяет работу при её отзыве.

/// Сверяет сохранённые и новые ответы только для выбранного устройства.
pub async fn receive_keys(
    source: std::sync::Arc<crate::messenger::MessengerSource>,
    sync: std::sync::Arc<crate::sync::Sync>,
    encryption: std::sync::Arc<crate::messenger::encryption::MessageEncryption>,
) {
    tokio::select! {
        () = revoke_ended_sessions(&sync, &encryption) => {},
        () = receive_key_responses(source, sync.clone(), encryption.clone()) => {},
    }
}

/// Отзывает память выбранного входа, если Auth перестал подтверждать его поколение.
async fn revoke_ended_sessions(
    sync: &crate::sync::Sync,
    encryption: &crate::messenger::encryption::MessageEncryption,
) {
    use futures::StreamExt;
    let auth = sync.auth();
    let mut sessions = Box::pin(auth.subscribe());
    while sessions.next().await.is_some() {
        if let Some(activation) = encryption.current_activation() {
            let session = activation.session();
            if auth
                .with_confirmed_generation(&session.owner, session.generation, || ())
                .is_err()
            {
                encryption.revoke_activation(&activation);
            }
        }
    }
}

/// Сверяет принятые Core ответы до изменения выбранного аккаунта или остановки профиля.
async fn receive_key_responses(
    source: std::sync::Arc<crate::messenger::MessengerSource>,
    sync: std::sync::Arc<crate::sync::Sync>,
    encryption: std::sync::Arc<crate::messenger::encryption::MessageEncryption>,
) {
    use crate::{messenger::encryption::key_exchange::KeyExchange, sync::SyncChange};
    let mut selections = encryption.observe_selection();
    let mut changes = sync.subscribe();
    let exchange = KeyExchange::new(source, sync.clone(), encryption.clone());
    let initial_delay = std::time::Duration::from_millis(250);
    let mut delay = initial_delay;
    'selection: loop {
        selections.borrow_and_update();
        let retry = if let Some(activation) = encryption.current_activation() {
            // Смена выбора отменяет сетевой запрос и ожидание повтора.
            tokio::select! {
                biased;
                result = selections.changed() => {
                    if result.is_err() { return; }
                    continue 'selection;
                }
                retry = receive_key_pages(&sync, &encryption, &exchange, &activation) => retry,
            }
        } else {
            false
        };
        if !retry {
            delay = initial_delay;
        }
        loop {
            tokio::select! {
                result = selections.changed() => {
                    if result.is_err() { return; }
                    continue 'selection;
                }
                () = tokio::time::sleep(delay), if retry => {
                    delay = (delay * 2).min(std::time::Duration::from_secs(30));
                    break;
                }
                result = changes.recv() => match result {
                    Ok(update) if matches!(update.change, SyncChange::KeyServiceMessage { .. }) => break,
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                    _ => {},
                },
            }
        }
    }
}

/// Проверяет страницы и возвращает признак временного сбоя для следующего прохода.
async fn receive_key_pages(
    sync: &crate::sync::Sync,
    encryption: &crate::messenger::encryption::MessageEncryption,
    exchange: &crate::messenger::encryption::key_exchange::KeyExchange,
    activation: &crate::messenger::encryption::EncryptionActivation,
) -> bool {
    use futures::{StreamExt, stream};
    let session = activation.session();
    let mut cursor = None;
    let mut retry = false;
    loop {
        if !encryption.is_active(activation) {
            return false;
        }
        let page = match sync.key_service_responses(
            &session.owner,
            session.generation,
            session.device_id,
            cursor,
        ) {
            Ok(page) => page,
            Err(error) => return key_page_retryable(&error),
        };
        // Ограничиваем число запросов и не задерживаем остальные одним медленным ответом.
        retry |= stream::iter(page.responses)
            .map(|hint| async move {
                if !encryption.is_active(activation) {
                    return false;
                }
                exchange
                    .apply_persisted_key_response(activation, &hint)
                    .await
                    .err()
                    .is_some_and(|error| key_response_retryable(&error))
            })
            .buffer_unordered(8)
            .fold(false, |retry, next| async move { retry | next })
            .await;
        cursor = page.next;
        if cursor.is_none() {
            return retry;
        }
    }
}

/// Повторяет временный сбой локального чтения или временную недоступность входа.
fn key_page_retryable(error: &crate::sync::SyncError) -> bool {
    use crate::{
        auth::{AuthError, IamError},
        storage::StorageError,
        sync::SyncError,
    };
    matches!(
        error,
        SyncError::Storage(StorageError::Sqlite(_))
            | SyncError::Auth(AuthError::Storage(_) | AuthError::WorkerUnavailable)
            | SyncError::Auth(AuthError::Iam(IamError::Temporary))
    )
}

/// Повторяет сетевой сбой или временный сбой хранилища. Отказы доступа не повторяются.
fn key_response_retryable(
    error: &crate::messenger::encryption::key_exchange::KeyExchangeError,
) -> bool {
    use crate::{
        auth::{AuthError, IamError},
        messenger::{
            encryption::key_exchange::KeyExchangeError as Error, history::OpenHistoryError,
            send::SendError,
        },
        runtime::SourceError,
        storage::StorageError,
    };
    matches!(
        error,
        Error::Worker
            | Error::DispatchBusy
            | Error::Store(_)
            | Error::History(StorageError::Sqlite(_))
            | Error::Auth(AuthError::Storage(_) | AuthError::WorkerUnavailable)
            | Error::Auth(AuthError::Iam(IamError::Temporary))
            | Error::Access(OpenHistoryError::Source(SourceError::Temporary))
            | Error::Access(OpenHistoryError::StaleWindow)
            | Error::Access(OpenHistoryError::Auth(
                AuthError::Storage(_) | AuthError::WorkerUnavailable
            ))
            | Error::Access(OpenHistoryError::Auth(AuthError::Iam(IamError::Temporary)))
            | Error::Access(OpenHistoryError::Sync(crate::sync::SyncError::Storage(
                StorageError::Sqlite(_)
            )))
            | Error::Send(SendError::Unknown | SendError::Rejected(408 | 429 | 500..=599))
    )
}

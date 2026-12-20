//! Запускает общий каталог и поток событий Core в одном рабочем потоке мобильного профиля.

use std::thread;

use tokio::sync::{mpsc, watch};
use workspace_core::bootstrap::ChatCatalog;
#[cfg(any(target_os = "ios", test))]
use workspace_core::{
    auth::Auth, bootstrap::chat_catalog, messenger::catalog::Catalog, runtime::Runtime,
};

use crate::session::SessionError;

/// Управляет рабочим потоком системного профиля.
pub(crate) struct ProfileRuntime {
    pub(crate) catalog: ChatCatalog, // Подписки и очередь повторов общего каталога.
    #[cfg(any(target_os = "ios", test))]
    pub(crate) executor: tokio::runtime::Handle, // Выполняет принятые Core команды после закрытия экрана.
    wake: mpsc::Sender<()>,  // Один ожидающий сигнал возврата приложения.
    stop: watch::Sender<()>, // Закрытие канала останавливает каталог и поток событий.
    thread: thread::JoinHandle<()>, // Рабочий поток освобождает профиль после остановки.
}

impl ProfileRuntime {
    /// Запускает задачи Core до восстановления сессий на том же Auth.
    #[cfg(any(target_os = "ios", test))]
    pub(crate) fn start(
        auth: Auth,
        catalog: Catalog,
        realtime: Runtime,
        keys: Option<(
            std::sync::Arc<workspace_core::messenger::MessengerSource>,
            std::sync::Arc<workspace_core::sync::Sync>,
            std::sync::Arc<workspace_core::messenger::encryption::MessageEncryption>,
        )>,
    ) -> Result<Self, SessionError> {
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| SessionError::WorkerUnavailable)?;
        let handle = executor.handle().clone();
        let (catalog, startup) = chat_catalog(catalog);
        let (stop, mut catalog_stop) = watch::channel(());
        let mut realtime_stop = catalog_stop.clone();
        let mut keys_stop = catalog_stop.clone();
        let (wake, wakes) = mpsc::channel::<()>(1);
        let thread = thread::Builder::new()
            .name("mobile-profile".into())
            .spawn(move || {
                executor.block_on(async move {
                    log::debug!("Запущена фоновая работа мобильного профиля");
                    let catalog = async {
                        tokio::select! {
                            biased;
                            _ = catalog_stop.changed() => {},
                            () = startup.run(&auth) => {},
                        }
                    };
                    let realtime = async {
                        // Core дождётся активных задач и уже начатых записей.
                        if let Err(error) = realtime
                            .run_with_wake(
                                async {
                                    let _ = realtime_stop.changed().await;
                                },
                                Some(wakes),
                            )
                            .await
                        {
                            log::error!("Остановился поток событий мобильного профиля: {error}");
                        }
                    };
                    let keys = async move {
                        if let Some((source, sync, encryption)) = keys {
                            tokio::select! {
                                biased;
                                _ = keys_stop.changed() => {},
                                () = receive_keys(source, sync, encryption) => {},
                            }
                        }
                    };
                    tokio::join!(catalog, realtime, keys);
                    log::debug!("Завершена фоновая работа мобильного профиля");
                });
                executor.shutdown_background();
            })
            .map_err(|_| SessionError::WorkerUnavailable)?;
        Ok(Self {
            catalog,
            executor: handle,
            wake,
            stop,
            thread,
        })
    }

    /// Просит Core переподключить открытые потоки. Один ожидающий сигнал уже достаточен.
    pub(crate) fn wake(&self) -> Result<(), SessionError> {
        match self.wake.try_send(()) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(())) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(())) => Err(SessionError::WorkerUnavailable),
        }
    }

    /// Останавливает фоновые задачи и ждёт освобождения профиля вне блокировки MobileAuth.
    pub(crate) fn close(self) {
        drop(self.stop);
        let _ = self.thread.join();
    }
}

#[cfg(test)]
mod tests;

/// Сверяет сохранённые и новые ответы только для выбранного устройства.
#[cfg(any(target_os = "ios", test))]
async fn receive_keys(
    source: std::sync::Arc<workspace_core::messenger::MessengerSource>,
    sync: std::sync::Arc<workspace_core::sync::Sync>,
    encryption: std::sync::Arc<workspace_core::messenger::encryption::MessageEncryption>,
) {
    use workspace_core::{messenger::encryption::key_exchange::KeyExchange, sync::SyncChange};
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
#[cfg(any(target_os = "ios", test))]
async fn receive_key_pages(
    sync: &workspace_core::sync::Sync,
    encryption: &workspace_core::messenger::encryption::MessageEncryption,
    exchange: &workspace_core::messenger::encryption::key_exchange::KeyExchange,
    activation: &workspace_core::messenger::encryption::EncryptionActivation,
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
#[cfg(any(target_os = "ios", test))]
fn key_page_retryable(error: &workspace_core::sync::SyncError) -> bool {
    use workspace_core::{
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
#[cfg(any(target_os = "ios", test))]
fn key_response_retryable(
    error: &workspace_core::messenger::encryption::key_exchange::KeyExchangeError,
) -> bool {
    use workspace_core::{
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
            | Error::Access(OpenHistoryError::Sync(
                workspace_core::sync::SyncError::Storage(StorageError::Sqlite(_))
            ))
            | Error::Send(SendError::Unknown | SendError::Rejected(408 | 429 | 500..=599))
    )
}

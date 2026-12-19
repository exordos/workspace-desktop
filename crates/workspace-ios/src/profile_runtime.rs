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
    loop {
        if let Some(activation) = encryption.current_activation() {
            let session = activation.session();
            let mut cursor = None;
            loop {
                let page = sync.key_service_responses(
                    &session.owner,
                    session.generation,
                    session.device_id,
                    cursor,
                );
                let Ok(page) = page else { break };
                for hint in page.responses {
                    if !encryption.is_active(&activation) {
                        break;
                    }
                    // Core проверяет ожидающий запрос и серверную запись перед сохранением.
                    let _ = exchange
                        .apply_persisted_key_response(&activation, &hint)
                        .await;
                }
                cursor = page.next;
                if cursor.is_none() || !encryption.is_active(&activation) {
                    break;
                }
            }
        }
        loop {
            tokio::select! {
                result = selections.changed() => {
                    if result.is_err() { return; }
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

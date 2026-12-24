//! Запускает общий Bootstrap на рабочем потоке Android-профиля и передаёт ему сигналы оболочки.

use std::{sync::Mutex, thread};

use tokio::sync::{mpsc, oneshot, watch};
use workspace_core::{
    bootstrap::{self, CatalogStartup},
    runtime::{Runtime, RuntimeError},
};

use crate::session::SessionError;

/// Управляет общим запуском, восстановлением и остановкой рабочего профиля.
pub(crate) struct ProfileRuntime {
    executor: tokio::runtime::Handle, // Запускает работу Core на потоке этого профиля.
    start: watch::Sender<bool>,       // Оболочка открыла подписку и разрешила восстановление.
    ready: watch::Receiver<Option<Result<(), SessionError>>>, // Итог первого восстановления.
    wake: mpsc::Sender<()>,           // Один ожидающий сигнал возврата приложения.
    stop: Mutex<Option<oneshot::Sender<()>>>, // Передаёт сигнал при закрытии или освобождении профиля.
    worker: Mutex<Option<thread::JoinHandle<()>>>, // Поток, который завершает общие задачи Core.
}

impl ProfileRuntime {
    /// Готовит bootstrap. Сессии восстанавливаются после команды от Android.
    pub(crate) fn new(
        runtime: Runtime,
        catalog: CatalogStartup,
        protected_keys: Option<impl Future<Output = ()> + Send + 'static>,
    ) -> Result<Self, SessionError> {
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| SessionError::WorkerUnavailable)?;
        let (start, mut starts) = watch::channel(false);
        let (publish, ready) = watch::channel(None);
        let (wake, wakes) = mpsc::channel(1);
        let (stop, mut shutdown) = oneshot::channel();
        let executor_handle = executor.handle().clone();
        let worker = thread::Builder::new()
            .name("workspace-android-profile".into())
            .spawn(move || {
                executor.block_on(async move {
                    tokio::select! {
                        biased;
                        _ = &mut shutdown => return,
                        started = starts.wait_for(|started| *started) => {
                            if started.is_err() {
                                return;
                            }
                        }
                    }
                    let mut keys = protected_keys.map(tokio::spawn);
                    let result: Result<(), RuntimeError> = bootstrap::run_with_wake(
                        runtime,
                        Some(catalog),
                        Some(wakes),
                        async {
                            let _ = shutdown.await;
                        },
                        |restored| {
                            publish.send_replace(Some(restored.map_err(Into::into)));
                            Ok(())
                        },
                    )
                    .await;
                    if let Some(task) = keys.take() {
                        task.abort();
                        let _ = task.await;
                    }
                    if result.is_err() {
                        publish.send_replace(Some(Err(SessionError::WorkerUnavailable)));
                    }
                });
            })
            .map_err(|_| SessionError::WorkerUnavailable)?;
        Ok(Self {
            executor: executor_handle,
            start,
            ready,
            wake,
            stop: Mutex::new(Some(stop)),
            worker: Mutex::new(Some(worker)),
        })
    }

    /// Начинает восстановление один раз и ждёт результат, опубликованный Bootstrap.
    pub(crate) async fn restore(&self) -> Result<(), SessionError> {
        self.start.send_replace(true);
        let mut ready = self.ready.clone();
        let result = ready
            .wait_for(Option::is_some)
            .await
            .map_err(|_| SessionError::WorkerUnavailable)?;
        (*result).ok_or(SessionError::WorkerUnavailable)?
    }

    /// Переносит запуск дочерней задачи с FFI на назначенный профильный поток.
    pub(crate) fn enter(&self) -> tokio::runtime::EnterGuard<'_> {
        self.executor.enter()
    }

    /// Передаёт сигнал пробуждения. Одного сигнала в очереди достаточно.
    pub(crate) fn wake(&self) -> Result<(), SessionError> {
        match self.wake.try_send(()) {
            Ok(()) | Err(mpsc::error::TrySendError::Full(())) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(())) => Err(SessionError::Closed),
        }
    }

    /// Останавливает общие задачи и ждёт завершения рабочего потока.
    pub(crate) fn stop(&self) -> Result<(), SessionError> {
        drop(self.stop.lock().unwrap().take());
        let worker = self.worker.lock().unwrap().take();
        if let Some(worker) = worker {
            worker.join().map_err(|_| SessionError::WorkerUnavailable)?;
        }
        Ok(())
    }
}

//! Проверяет, что поток событий следует входу и завершается вместе с профилем.

use std::{
    sync::{Arc, Mutex, mpsc as blocking_mpsc},
    time::Duration,
};

use futures::{future::BoxFuture, stream};
use tokio::{sync::mpsc, time::timeout};
use workspace_core::{
    context::SessionGeneration,
    messenger::MessengerSource,
    runtime::{EventSource, EventStream, SourceError, SourceSession},
    storage::Storage,
    sync::Sync as CoreSync,
};

use crate::{
    MobileAuth,
    session::tests::{auth_for_server, sign_in},
};

use super::*;

/// Удерживает закрытие потока, пока тест ставит пробуждение в очередь и завершает сессию.
type CloseGate = Arc<Mutex<Option<blocking_mpsc::Receiver<()>>>>;

/// Записывает открытие и закрытие потока с поколением сессии.
struct TestSource {
    changes: mpsc::UnboundedSender<(SessionGeneration, bool)>, // События наблюдателя теста.
    close_gate: CloseGate, // Удерживает одно закрытие, когда этого требует тест.
}

impl EventSource for TestSource {
    /// Даёт потоку свой ключ в Runtime.
    fn id(&self) -> &str {
        "test-profile"
    }

    /// Отмечает открытие и оставляет поток ждать событий до отмены из Core.
    fn connect(&self, session: SourceSession) -> BoxFuture<'_, Result<EventStream, SourceError>> {
        let changes = self.changes.clone();
        let close_gate = self.close_gate.clone();
        Box::pin(async move {
            let generation = session.generation;
            changes.send((generation, true)).unwrap();
            let connection = Connection {
                generation,
                changes,
                close_gate,
            };
            let stream: EventStream = Box::pin(stream::poll_fn(move |cx| connection.wait(cx)));
            Ok(stream)
        })
    }
}

/// Отмечает момент освобождения соединения.
struct Connection {
    generation: SessionGeneration, // Вход, который открыл поток.
    changes: mpsc::UnboundedSender<(SessionGeneration, bool)>, // События наблюдателя теста.
    close_gate: CloseGate,         // Позволяет отложить завершение потока.
}

impl Connection {
    /// Оставляет поток открытым и ждёт отмены.
    fn wait<T>(&self, _: &mut std::task::Context<'_>) -> std::task::Poll<Option<T>> {
        std::task::Poll::Pending
    }
}

impl Drop for Connection {
    /// Передаёт наблюдателю событие закрытия потока соединения.
    fn drop(&mut self) {
        let close_gate = self.close_gate.lock().unwrap().take();
        let _ = self.changes.send((self.generation, false));
        if let Some(close_gate) = close_gate {
            close_gate
                .recv_timeout(Duration::from_secs(5))
                .expect("тест освободил поток");
        }
    }
}

/// Один Runtime следует за входами того же Auth и освобождает соединение до возврата из close.
#[tokio::test]
async fn profile_realtime_follows_auth_and_stops_before_close_returns() {
    let auth = auth_for_server(Some("https://127.0.0.1:1".into()));
    let storage = Arc::new(Storage::in_memory().unwrap());
    let source = MessengerSource::new().unwrap();
    let sync = Arc::new(CoreSync::new(auth.clone(), storage.clone()));
    let (observed, mut changes) = mpsc::unbounded_channel();
    let close_gate = CloseGate::default();
    let realtime = Runtime::new(
        sync,
        vec![Arc::new(TestSource {
            changes: observed,
            close_gate: close_gate.clone(),
        })],
    )
    .unwrap();
    let runtime =
        ProfileRuntime::start(auth.clone(), source.catalog(storage), realtime, None).unwrap();
    let mobile = MobileAuth::with_profile(auth.clone(), Some(runtime), None);

    let owner = sign_in(&auth, "alice");
    let first = auth.snapshot()[0].generation;
    assert_eq!(
        timeout(Duration::from_secs(3), changes.recv())
            .await
            .expect("первый вход"),
        Some((first, true)),
    );

    mobile.wake_realtime().unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), changes.recv())
            .await
            .expect("закрытие старого потока после возврата"),
        Some((first, false)),
    );
    assert_eq!(
        timeout(Duration::from_secs(3), changes.recv())
            .await
            .expect("новый поток того же входа"),
        Some((first, true)),
    );

    let (release, hold_close) = blocking_mpsc::channel();
    *close_gate.lock().unwrap() = Some(hold_close);
    mobile.wake_realtime().unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), changes.recv())
            .await
            .expect("закрытие потока перед выходом"),
        Some((first, false)),
    );
    // Runtime ещё занят закрытием потока. Второй сигнал заполняет очередь, третий сливается с ним.
    mobile.wake_realtime().unwrap();
    mobile.wake_realtime().unwrap();
    mobile.logout(owner.into(), first.0).await.unwrap();
    release.send(()).unwrap();

    sign_in(&auth, "alice");
    let second = auth.snapshot()[0].generation;
    assert_ne!(first, second);
    assert_eq!(
        timeout(Duration::from_secs(3), changes.recv())
            .await
            .expect("повторный вход"),
        Some((second, true)),
    );

    mobile.close();
    assert_eq!(mobile.wake_realtime(), Err(SessionError::Closed));
    assert_eq!(changes.try_recv(), Ok((second, false)));
    assert_eq!(
        changes.try_recv(),
        Err(mpsc::error::TryRecvError::Disconnected)
    );
}

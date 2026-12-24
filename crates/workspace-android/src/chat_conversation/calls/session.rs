//! Удерживает допуск Core во время подключения и освобождает его ровно один раз.

use super::{CallContext, WorkspaceCallError};
use crate::attachments::attachment_session_revoked;
use std::{sync::Arc, time::Duration};
use tokio::sync::{OwnedSemaphorePermit, watch};
use uuid::Uuid;
use workspace_core::messenger::calls::WorkspaceCallGrant;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Системный медиаклиент получает секрет только на время установления соединения.
#[uniffi::export(with_foreign)]
#[async_trait::async_trait]
pub trait AndroidWorkspaceCallMedia: Send + Sync {
    /// Подключает LiveKit. Результат подтверждает, что комната может работать.
    async fn connect(&self, endpoint: String, token: String) -> Result<(), WorkspaceCallError>;

    /// Освобождает комнату и локальные устройства после выхода или отмены.
    async fn disconnect(&self) -> Result<(), WorkspaceCallError>;
}

impl From<uniffi::UnexpectedUniFFICallbackError> for WorkspaceCallError {
    /// Отбрасывает платформенные детали, которые могут содержать адрес или токен.
    fn from(_: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Media
    }
}

/// Подтверждённое подключение. Пока оно открыто, профиль не начинает второй вход.
#[derive(uniffi::Object)]
pub struct WorkspaceCallSession {
    stop: watch::Sender<bool>, // Отменяет подключение или просит выполнить выход.
    done: watch::Receiver<Option<Result<(), WorkspaceCallError>>>, // Единый результат очистки.
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceCallSession {
    /// Запрашивает выход и ждёт уже принятую очистку, даже при повторном вызове.
    pub async fn leave(&self) -> Result<(), WorkspaceCallError> {
        self.stop();
        self.await_ended().await
    }

    /// Ждёт закрытия платформенной комнаты и подтверждения Core.
    pub async fn await_ended(&self) -> Result<(), WorkspaceCallError> {
        let mut done = self.done.clone();
        let settled = done
            .wait_for(Option::is_some)
            .await
            .map_err(|_| WorkspaceCallError::Unavailable)?;
        (*settled).ok_or(WorkspaceCallError::Unavailable)?
    }

    /// Запускает очистку без ожидания, например при освобождении экрана.
    pub fn stop(&self) {
        self.stop.send_replace(true);
    }
}

impl Drop for WorkspaceCallSession {
    /// Отзывает допуск при освобождении последней ссылки на комнату.
    fn drop(&mut self) {
        self.stop();
    }
}

/// Отзывает ожидающую попытку, если оболочка отменила вызов до получения комнаты.
struct PendingJoin(Option<watch::Sender<bool>>); // Сигнал остаётся взведённым до передачи комнаты.

impl Drop for PendingJoin {
    /// Будит исполнителя, чтобы поздний допуск не подключил комнату после отмены.
    fn drop(&mut self) {
        if let Some(stop) = self.0.take() {
            stop.send_replace(true);
        }
    }
}

/// Доводит однажды принятый запрос до результата, даже если его больше не ждёт Kotlin.
pub(super) async fn join(
    context: CallContext,
    meet: Uuid,
    media: Arc<dyn AndroidWorkspaceCallMedia>,
) -> Result<Arc<WorkspaceCallSession>, WorkspaceCallError> {
    let device = context
        .profile
        .call_device
        .ok_or(WorkspaceCallError::Unavailable)?;
    let permit = context
        .profile
        .call_slot
        .clone()
        .try_acquire_owned()
        .map_err(|_| WorkspaceCallError::Busy)?;
    let (stop, _) = watch::channel(false);
    let mut pending = PendingJoin(Some(stop.clone()));
    let session = tokio::spawn(connect(context, meet, device, media, stop, permit))
        .await
        .map_err(|_| WorkspaceCallError::Unavailable)??;
    pending.0.take();
    Ok(session)
}

/// Входит через Core и передаёт допуск медиаклиенту только при живом показе.
async fn connect(
    context: CallContext,
    meet: Uuid,
    device: Uuid,
    media: Arc<dyn AndroidWorkspaceCallMedia>,
    stop: watch::Sender<bool>,
    permit: OwnedSemaphorePermit,
) -> Result<Arc<WorkspaceCallSession>, WorkspaceCallError> {
    context.check_route()?;
    if *stop.borrow() {
        return Err(WorkspaceCallError::StaleSession);
    }
    // Держим слот до результата join, включая поздний ответ после отмены.
    let profile = &context.profile;
    let grant = profile
        .source
        .join_workspace_call(
            &profile.sync,
            &context.owner,
            context.generation,
            context.scope,
            meet,
            device,
        )
        .await?;
    if context.check_route().is_err() || *stop.borrow() {
        let _ = profile
            .source
            .leave_workspace_meet(&profile.auth, grant)
            .await;
        return Err(WorkspaceCallError::StaleSession);
    }

    let connected = {
        let mut route = context.route.clone();
        // Адрес и секрет переходят только в один вызов адаптера, без записи в модель экрана.
        let connect = grant.with_access(|endpoint, token| {
            media.connect(endpoint.as_str().to_owned(), token.to_owned())
        });
        tokio::select! {
            biased;
            _ = stop_requested(&context, stop.subscribe()) => Err(WorkspaceCallError::StaleSession),
            _ = route.wait_for(|closed| *closed) => Err(WorkspaceCallError::StaleSession),
            result = tokio::time::timeout(CONNECT_TIMEOUT, connect) => result.unwrap_or(Err(WorkspaceCallError::Media)),
        }
    };
    if let Err(error) = connected.and_then(|_| context.check_route()) {
        let _ = cleanup(&context, media, grant).await;
        return Err(error);
    }

    let (completed, done) = watch::channel(None);
    let closing = stop.subscribe();
    tokio::spawn(async move {
        // После подключения комната принадлежит аккаунту, даже если история свернулась.
        stop_requested(&context, closing).await;
        let result = cleanup(&context, media, grant).await;
        drop(permit);
        completed.send_replace(Some(result));
    });
    Ok(Arc::new(WorkspaceCallSession { stop, done }))
}

/// Ждёт ручного выхода, закрытия профиля или отзыва точного входа.
async fn stop_requested(context: &CallContext, mut stop: watch::Receiver<bool>) {
    let profile = &context.profile;
    let mut closed = profile.media_closed.subscribe();
    tokio::select! {
        biased;
        _ = stop.wait_for(|requested| *requested) => {}
        _ = closed.wait_for(|closed| *closed) => {}
        _ = attachment_session_revoked(profile, &context.owner, context.generation) => {}
    }
}

/// Освобождает медиаклиент и всегда завершает выданный Core вход.
async fn cleanup(
    context: &CallContext,
    media: Arc<dyn AndroidWorkspaceCallMedia>,
    grant: WorkspaceCallGrant,
) -> Result<(), WorkspaceCallError> {
    let media_result = tokio::time::timeout(DISCONNECT_TIMEOUT, media.disconnect())
        .await
        .unwrap_or(Err(WorkspaceCallError::Media));
    context
        .profile
        .source
        .leave_workspace_meet(&context.profile.auth, grant)
        .await?;
    media_result
}

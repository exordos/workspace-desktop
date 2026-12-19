//! Передаёт мобильному интерфейсу подписку Core на проверенные фотографии сотрудников.

use std::sync::Arc;

use tokio::sync::{Mutex, watch};
use uuid::Uuid;
use workspace_core::{
    auth::Auth,
    context::{OwnerContext as CoreOwnerContext, SessionGeneration},
    directory::{AvatarState, AvatarStore},
};

use crate::{MobileAuth, OwnerContext, SessionError};

/// Состояние фотографии без адресов внешних источников.
#[derive(uniffi::Enum)]
pub enum MobileAvatar {
    Ready { bytes: Vec<u8> }, // Проверенные Core байты изображения.
    Missing,                  // Фото отсутствует или недоступно.
    SessionEnded,             // Вход больше не действует.
}

/// Подписка на фото одного сотрудника в одном поколении входа.
#[derive(uniffi::Object)]
pub struct MobileAvatarSubscription {
    receiver: Mutex<(watch::Receiver<AvatarState>, bool)>, // Последнее состояние Core.
    closed: watch::Sender<bool>,                           // Прерывает ожидание при уходе с экрана.
    auth: Auth,                    // Проверяет поколение перед выдачей байтов.
    owner: CoreOwnerContext,       // Владелец фотографии.
    generation: SessionGeneration, // Поколение исходного входа.
}

#[uniffi::export]
impl MobileAvatarSubscription {
    /// Возвращает следующее состояние, пока вход и экран действуют.
    pub async fn next(&self) -> Option<MobileAvatar> {
        let mut closed = self.closed.subscribe();
        let mut reader = self.receiver.lock().await;
        let (receiver, first) = &mut *reader;
        loop {
            if *closed.borrow() {
                return None;
            }
            if !*first {
                tokio::select! {
                    biased;
                    _ = closed.changed() => return None,
                    change = receiver.changed() => { change.ok()?; }
                }
            }
            *first = false;
            let state = receiver.borrow_and_update().clone();
            let result = self
                .auth
                .with_confirmed_generation(&self.owner, self.generation, || match state {
                    AvatarState::Loading => None,
                    AvatarState::Ready(image) => Some(MobileAvatar::Ready {
                        bytes: image.bytes.clone(),
                    }),
                    AvatarState::Missing | AvatarState::Failed => Some(MobileAvatar::Missing),
                    AvatarState::SessionEnded => Some(MobileAvatar::SessionEnded),
                })
                .ok()?;
            if let Some(result) = result {
                // Ждём изменения перед следующим ответом, даже если оно пришло во время чтения.
                return Some(result);
            }
        }
    }

    /// Прерывает ожидание при закрытии экрана.
    pub fn close(&self) {
        self.closed.send_replace(true);
    }
}

#[uniffi::export]
impl MobileAuth {
    /// Подписывает экран на фото через общий кэш Core и проверенный вход.
    pub async fn subscribe_to_avatar(
        &self,
        owner: OwnerContext,
        generation: u64,
        user_id: String,
    ) -> Result<Arc<MobileAvatarSubscription>, SessionError> {
        let id = Uuid::parse_str(&user_id).map_err(|_| SessionError::WorkerUnavailable)?;
        let owner: CoreOwnerContext = owner.into();
        let generation = SessionGeneration(generation);
        let (auth, services) = self.direct_chat_services().ok_or(SessionError::Closed)?;
        let executor = services
            .read_executor
            .ok_or(SessionError::WorkerUnavailable)?;
        let request_owner = owner.clone();
        let receiver = executor
            .spawn(async move {
                AvatarStore::new(services.sync, services.source).subscribe(
                    &request_owner,
                    generation,
                    id,
                )
            })
            .await
            .map_err(|_| SessionError::WorkerUnavailable)??;
        Ok(Arc::new(MobileAvatarSubscription {
            receiver: Mutex::new((receiver, true)),
            closed: watch::channel(false).0,
            auth,
            owner,
            generation,
        }))
    }
}

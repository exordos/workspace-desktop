//! Подключает Android Keystore к Core и выдаёт разрешение выбранного показа защищённого чата.

use std::{
    path::Path,
    sync::{Arc, Weak},
};

use uuid::Uuid;
use workspace_core::{
    context::SessionGeneration,
    messenger::encryption::{
        EncryptionActivation, EncryptionSession, KeyStoreError, MessageEncryption,
        store::{ChatKeyRecords, StoredChatKeys, device_id},
    },
};
use zeroize::Zeroizing;

use crate::{
    profile::{ProfileServices, WorkspaceProfile},
    secret_store::SecretStoreError,
    sections::SectionReadError,
    session::{OwnerContext, SessionError},
};

pub(crate) mod history;

/// Хранит целые защищённые записи Core в приватном пространстве Android Keystore.
#[uniffi::export(with_foreign)]
pub trait AndroidChatKeyRecords: Send + Sync {
    /// Читает запись. None означает её отсутствие, ошибка означает недоступное хранилище.
    fn read(&self, key: String) -> Result<Option<Vec<u8>>, SecretStoreError>;

    /// Атомарно заменяет перемещённую запись в приватном хранилище приложения.
    fn write(&self, key: String, value: Vec<u8>) -> Result<(), SecretStoreError>;
}

/// Платформенный порт непрозрачных записей Core без преобразования формата.
struct AndroidRecords(Arc<dyn AndroidChatKeyRecords>); // Долгоживущий Android-адаптер профиля.

impl ChatKeyRecords for AndroidRecords {
    /// Читает системную запись и очищает рабочую копию Rust при освобождении.
    fn read(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, KeyStoreError> {
        self.0
            .read(account.to_owned())
            .map(|value| value.map(Zeroizing::new))
            .map_err(|_| KeyStoreError)
    }

    /// Сохраняет одну целую запись через системный адаптер.
    fn write(&mut self, account: &str, data: &[u8]) -> Result<(), KeyStoreError> {
        self.0
            .write(account.to_owned(), data.to_vec())
            .map_err(|_| KeyStoreError)
    }
}

/// Подключение устройства к общему движку сообщений.
pub(crate) struct ProfileEncryption {
    pub(crate) engine: Arc<MessageEncryption>, // Общий движок и выбранная активация защиты.
    pub(crate) device: Uuid,                   // Локальный стабильный идентификатор этого профиля.
}

/// Возможность открыть защищённый чат в данном локальном профиле.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum ProtectedChatAvailability {
    Available,           // Android открыл стабильное устройство и порт защищённых записей.
    IdentityUnavailable, // Текущий идентификатор устройства нельзя прочитать или создать.
    NotConfigured,       // Профиль открыт без порта защищённых записей.
}

/// Сохраняет причину недоступности защиты независимо от обычных разделов профиля.
pub(crate) enum ProfileProtection {
    Ready(ProfileEncryption), // Подтверждённое подключение Core к устройству.
    IdentityUnavailable,      // Стабильная идентичность не подтверждена.
    NotConfigured,            // Обычный профиль без системного порта ключей.
}

impl ProfileProtection {
    /// Подключает защиту по прежнему UUID или оставляет её выключенной до восстановления устройства.
    pub(crate) fn open(path: &Path, records: Option<Arc<dyn AndroidChatKeyRecords>>) -> Self {
        match records {
            Some(records) => match ProfileEncryption::new(path, records) {
                Ok(encryption) => Self::Ready(encryption),
                Err(_) => Self::IdentityUnavailable,
            },
            None => Self::NotConfigured,
        }
    }

    /// Возвращает движок только при подтверждённой идентичности устройства.
    pub(crate) fn ready(&self) -> Option<&ProfileEncryption> {
        match self {
            Self::Ready(encryption) => Some(encryption),
            _ => None,
        }
    }

    /// Проецирует причину недоступности для Android без системных подробностей.
    fn availability(&self) -> ProtectedChatAvailability {
        match self {
            Self::Ready(_) => ProtectedChatAvailability::Available,
            Self::IdentityUnavailable => ProtectedChatAvailability::IdentityUnavailable,
            Self::NotConfigured => ProtectedChatAvailability::NotConfigured,
        }
    }
}

impl ProfileEncryption {
    /// Открывает тот же Core формат, который используют другие клиенты.
    pub(crate) fn new(
        path: &Path,
        records: Arc<dyn AndroidChatKeyRecords>,
    ) -> Result<Self, SessionError> {
        let device = device_id(path).map_err(|_| SessionError::Storage)?;
        let engine = Arc::new(MessageEncryption::new(Arc::new(StoredChatKeys::new(
            AndroidRecords(records),
        ))));
        Ok(Self { engine, device })
    }
}

/// Владение одним показом профиля. Устаревший handle не может отозвать новый показ.
#[derive(uniffi::Object)]
pub struct ProtectedChatActivation {
    pub(crate) profile: Weak<ProfileServices>, // Закрытый профиль не удерживается экраном.
    pub(crate) activation: EncryptionActivation, // Точное разрешение на текущий показ.
}

#[uniffi::export]
impl WorkspaceProfile {
    /// Передаёт оболочке причину отсутствия локального доступа к защите.
    pub fn protected_chat_availability(
        &self,
    ) -> Result<ProtectedChatAvailability, SectionReadError> {
        Ok(self.services()?.encryption.availability())
    }

    /// Выбирает подтверждённый аккаунт и создаёт разрешение для нового Android-показа.
    pub fn activate_protected_chat(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Arc<ProtectedChatActivation>, SectionReadError> {
        let services = self.services()?;
        let encryption = match &services.encryption {
            ProfileProtection::Ready(encryption) => encryption,
            ProfileProtection::IdentityUnavailable => return Err(SectionReadError::Unavailable),
            ProfileProtection::NotConfigured => return Err(SectionReadError::Denied),
        };
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let profile_closed = services.media_closed.borrow();
        if *profile_closed {
            return Err(SectionReadError::StaleSession);
        }
        let activation = services
            .auth
            .with_confirmed_generation(&owner, generation, || {
                encryption.engine.activate_fresh_session(EncryptionSession {
                    owner: owner.clone(),
                    generation,
                    device_id: encryption.device,
                })
            })?;
        Ok(Arc::new(ProtectedChatActivation {
            profile: Arc::downgrade(&services),
            activation,
        }))
    }
}

#[uniffi::export]
impl ProtectedChatActivation {
    /// Отзывает доступ только этого показа и очищает ключи, удерживаемые выбранным контекстом.
    pub fn stop(&self) {
        if let Some(profile) = self.profile.upgrade()
            && let Some(encryption) = profile.encryption.ready()
        {
            encryption.engine.revoke_activation(&self.activation);
        }
    }
}

impl Drop for ProtectedChatActivation {
    /// Закрывает разрешение при освобождении последней ссылки на показ.
    fn drop(&mut self) {
        self.stop();
    }
}

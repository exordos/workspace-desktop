//! Передаёт операции защищённого хранилища Auth системному адаптеру Android.

use std::sync::Arc;

use workspace_core::auth::{SecretStore, StoreError};

/// Причина, по которой Android не смог выполнить операцию защищённого хранения.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error, uniffi::Error)]
pub enum SecretStoreError {
    #[error("Android protected storage is unavailable")]
    Unavailable, // Ключ или запись нельзя прочитать, изменить или удалить.
}

impl From<uniffi::UnexpectedUniFFICallbackError> for SecretStoreError {
    /// Возвращает безопасную категорию ошибки без деталей системного исключения.
    fn from(_: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Unavailable
    }
}

/// Системное хранилище, которое вызывается синхронно из фоновых потоков Rust.
#[uniffi::export(with_foreign)]
pub trait AndroidSecretStore: Send + Sync {
    /// Читает запись. None означает, что записи нет.
    fn load(&self, key: String) -> Result<Option<String>, SecretStoreError>;

    /// Атомарно добавляет или заменяет запись.
    fn save(&self, key: String, value: String) -> Result<(), SecretStoreError>;

    /// Удаляет запись. Повторный вызов для отсутствующего ключа успешен.
    fn remove(&self, key: String) -> Result<(), SecretStoreError>;
}

/// Связывает контракт Core с реализацией защищённого хранилища в Kotlin.
pub(crate) struct AndroidSecrets(pub(crate) Arc<dyn AndroidSecretStore>); // Системный порт профиля.

impl SecretStore for AndroidSecrets {
    /// Передаёт чтение, сохраняя различие между отсутствием записи и сбоем.
    fn load(&self, key: &str) -> Result<Option<String>, StoreError> {
        self.0.load(key.into()).map_err(|_| StoreError)
    }

    /// Записывает секрет через системный адаптер.
    fn save(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.0
            .save(key.into(), value.into())
            .map_err(|_| StoreError)
    }

    /// Удаляет секрет или сообщает Core о необходимости повтора.
    fn remove(&self, key: &str) -> Result<(), StoreError> {
        self.0.remove(key.into()).map_err(|_| StoreError)
    }
}

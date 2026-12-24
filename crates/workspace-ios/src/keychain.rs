//! Хранит секреты входа и мобильных уведомлений в отдельных сервисах Keychain iOS.

use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};
use workspace_core::auth::{SecretStore, StoreError};

const AUTH_SERVICE: &str = "com.workspace.ios.auth";
const PUSH_SERVICE: &str = "com.workspace.ios.push-registration";
const ITEM_NOT_FOUND: i32 = -25300; // errSecItemNotFound из Security.framework.

/// Адаптер Keychain для секретов мобильного клиента.
pub(crate) struct IosKeychain(&'static str); // Сервис доступен только текущему приложению.

impl IosKeychain {
    /// Подключает прежние записи токенов авторизации.
    pub(crate) fn auth() -> Self {
        Self(AUTH_SERVICE)
    }

    /// Отдельный сервис для журнала и ключей будущих превью.
    pub(crate) fn push() -> Self {
        Self(PUSH_SERVICE)
    }
}

impl SecretStore for IosKeychain {
    /// Возвращает секрет или `None`, если в Keychain ещё нет записи с таким ключом.
    fn load(&self, key: &str) -> Result<Option<String>, StoreError> {
        match get_generic_password(self.0, key) {
            Ok(value) => String::from_utf8(value).map(Some).map_err(|_| StoreError),
            Err(error) if error.code() == ITEM_NOT_FOUND => Ok(None),
            Err(_) => Err(StoreError),
        }
    }

    /// Сохраняет секрет в Keychain. Повторный вызов заменяет секрет с тем же ключом.
    fn save(&self, key: &str, value: &str) -> Result<(), StoreError> {
        set_generic_password(self.0, key, value.as_bytes()).map_err(|_| StoreError)
    }

    /// Удаляет секрет. Если записи уже нет, очистка считается завершённой.
    fn remove(&self, key: &str) -> Result<(), StoreError> {
        match delete_generic_password(self.0, key) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == ITEM_NOT_FOUND => Ok(()),
            Err(_) => Err(StoreError),
        }
    }
}

//! Хранит токены обновления в Keychain iOS через штатный интерфейс секретов ядра.

use security_framework::passwords::{
    delete_generic_password, get_generic_password, set_generic_password,
};
use workspace_core::auth::{SecretStore, StoreError};

const SERVICE: &str = "com.workspace.ios.auth";
const ITEM_NOT_FOUND: i32 = -25300; // errSecItemNotFound из Security.framework.

/// Адаптер Keychain для секретов мобильного клиента.
pub(crate) struct IosKeychain;

impl SecretStore for IosKeychain {
    /// Возвращает токен или `None`, если в Keychain ещё нет записи с таким ключом.
    fn load(&self, key: &str) -> Result<Option<String>, StoreError> {
        match get_generic_password(SERVICE, key) {
            Ok(value) => String::from_utf8(value).map(Some).map_err(|_| StoreError),
            Err(error) if error.code() == ITEM_NOT_FOUND => Ok(None),
            Err(_) => Err(StoreError),
        }
    }

    /// Сохраняет токен в Keychain. Повторный вызов заменяет токен с тем же ключом.
    fn save(&self, key: &str, value: &str) -> Result<(), StoreError> {
        set_generic_password(SERVICE, key, value.as_bytes()).map_err(|_| StoreError)
    }

    /// Удаляет токен. Если записи уже нет, очистка считается завершённой.
    fn remove(&self, key: &str) -> Result<(), StoreError> {
        match delete_generic_password(SERVICE, key) {
            Ok(()) => Ok(()),
            Err(error) if error.code() == ITEM_NOT_FOUND => Ok(()),
            Err(_) => Err(StoreError),
        }
    }
}

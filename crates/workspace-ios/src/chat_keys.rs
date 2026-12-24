//! Подключает системный Keychain iOS к общему хранилищу ключей чатов.

use security_framework::passwords::{get_generic_password, set_generic_password};
pub(crate) use workspace_core::messenger::encryption::store::device_id;
use workspace_core::messenger::encryption::{
    KeyStoreError,
    store::{ChatKeyRecords, StoredChatKeys},
};
use zeroize::Zeroizing;

const SERVICE: &str = "com.workspace.ios.chat-keys";
const ITEM_NOT_FOUND: i32 = -25300;

/// Системные записи ключей текущего приложения.
struct IosChatKeyRecords;

impl ChatKeyRecords for IosChatKeyRecords {
    /// Читает защищённую запись или сообщает, что она отсутствует.
    fn read(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, KeyStoreError> {
        match get_generic_password(SERVICE, account) {
            Ok(value) => Ok(Some(Zeroizing::new(value))),
            Err(error) if error.code() == ITEM_NOT_FOUND => Ok(None),
            Err(_) => Err(KeyStoreError),
        }
    }

    /// Заменяет целую запись в Keychain.
    fn write(&mut self, account: &str, data: &[u8]) -> Result<(), KeyStoreError> {
        set_generic_password(SERVICE, account, data).map_err(|_| KeyStoreError)
    }
}

/// Подключает общий формат к Keychain iOS.
pub(crate) fn keychain() -> StoredChatKeys {
    StoredChatKeys::new(IosChatKeyRecords)
}

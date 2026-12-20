//! Подключает системный Keychain iOS к общему хранилищу ключей чатов.

use security_framework::passwords::{get_generic_password, set_generic_password};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};
use uuid::Uuid;
use workspace_core::messenger::encryption::{
    KeyStoreError,
    store::{ChatKeyRecords, StoredChatKeys},
};
use zeroize::Zeroizing;

const SERVICE: &str = "com.workspace.ios.chat-keys";
const ITEM_NOT_FOUND: i32 = -25300;

/// Возвращает стабильный UUID профиля. Вызывать под блокировкой открытого профиля.
pub(crate) fn device_id(directory: &Path) -> io::Result<Uuid> {
    let path = directory.join("chat-device-id");
    match fs::read_to_string(&path) {
        Ok(value) => Uuid::parse_str(value.trim())
            .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let id = Uuid::new_v4();
            let mut file = tempfile::NamedTempFile::new_in(directory)?;
            writeln!(file, "{id}")?;
            file.as_file().sync_all()?;
            file.persist_noclobber(path)?;
            Ok(id)
        }
        Err(error) => Err(error),
    }
}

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

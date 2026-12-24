//! Хранит метаданные аккаунтов в каталоге, который передаёт оболочка приложения.
//! Здесь открывается хранилище, затем описаны чтение, атомарное обновление и тесты.

use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;

use crate::auth::{AccountRecord, AccountStore, StoreError};
use crate::context::AccountId;

/// Хранилище записей аккаунтов в одном JSON-файле.
pub struct JsonAccountStore {
    preference_path: PathBuf, // Путь к отдельной настройке выбранного аккаунта.
    path: PathBuf,            // Путь к файлу с записями аккаунтов.
    _process_lock: File, // Открытый файл, который не даёт второму процессу менять записи одновременно.
    write_lock: Mutex<()>, // Блокировка записи между потоками одного процесса.
}

impl JsonAccountStore {
    /// Создаёт каталог и пытается получить исключительный доступ к хранилищу.
    pub fn open(directory: &Path) -> io::Result<Self> {
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(directory)?;

        let mut options = OpenOptions::new();
        options.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options.open(directory.join("accounts.lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(io::Error::new(
                    ErrorKind::WouldBlock,
                    "another Workspace auth process is using the account store",
                ));
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }

        Ok(Self {
            path: directory.join("accounts.json"),
            preference_path: directory.join("preferred-account.json"),
            _process_lock: lock,
            write_lock: Mutex::new(()),
        })
    }

    /// Читает JSON. Если файла ещё нет, возвращает пустой список.
    fn read(&self) -> Result<Vec<AccountRecord>, StoreError> {
        match File::open(&self.path) {
            Ok(file) => serde_json::from_reader(io::BufReader::new(file)).map_err(|_| StoreError),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Vec::new()),
            Err(_) => Err(StoreError),
        }
    }

    /// Читает ID из отдельной настройки, где может ещё лежать удалённый аккаунт.
    fn read_preference(&self) -> io::Result<Option<AccountId>> {
        match fs::read(&self.preference_path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|error| io::Error::new(ErrorKind::InvalidData, error)),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Удаляет настройку под блокировкой записи. Повторный вызов безопасен.
    fn remove_preference(&self) -> Result<(), StoreError> {
        match fs::remove_file(&self.preference_path) {
            Ok(()) => {
                let _ = self
                    .preference_path
                    .parent()
                    .and_then(|directory| File::open(directory).ok())
                    .and_then(|directory| directory.sync_all().ok());
                Ok(())
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(_) => Err(StoreError),
        }
    }

    /// Проверяет выбор по записям профиля под блокировкой, даже до восстановления сессий.
    fn live_preference(&self) -> Result<Option<AccountId>, StoreError> {
        let Some(preferred) = self.read_preference().map_err(|_| StoreError)? else {
            return Ok(None);
        };
        if self
            .read()?
            .iter()
            .any(|record| record.context.account_id == preferred && !record.signed_out)
        {
            return Ok(Some(preferred));
        }
        self.remove_preference()?;
        Ok(None)
    }

    /// Пишет данные во временный файл и заменяет им основной после успешной записи.
    fn write(path: &Path, value: &(impl Serialize + ?Sized)) -> Result<(), StoreError> {
        let directory = path.parent().ok_or(StoreError)?;
        let mut file = tempfile::NamedTempFile::new_in(directory).map_err(|_| StoreError)?;
        serde_json::to_writer(file.as_file_mut(), value).map_err(|_| StoreError)?;
        file.flush().map_err(|_| StoreError)?;
        file.as_file().sync_all().map_err(|_| StoreError)?;
        file.persist(path).map_err(|_| StoreError)?;
        // Переименование уже заменило запись. Сбой синхронизации каталога её не отменит.
        let _ = File::open(directory).and_then(|directory| directory.sync_all());
        Ok(())
    }
}

impl AccountStore for JsonAccountStore {
    /// Загружает сохранённые записи аккаунтов.
    fn load(&self) -> Result<Vec<AccountRecord>, StoreError> {
        self.read()
    }

    /// Под блокировкой добавляет или заменяет одну запись аккаунта.
    fn save(&self, record: &AccountRecord) -> Result<(), StoreError> {
        let _guard = self.write_lock.lock().map_err(|_| StoreError)?;
        let mut records = self.read()?;
        if let Some(existing) = records
            .iter_mut()
            .find(|existing| existing.context.account_id == record.context.account_id)
        {
            if existing.signed_out && !record.signed_out {
                // Убираем старый выбор до замены отметки, чтобы сбой не вернул его при входе.
                match self.read_preference() {
                    Ok(Some(preferred)) if preferred == record.context.account_id => {
                        self.remove_preference()?;
                    }
                    Ok(_) => {}
                    // Повреждённые данные не содержат действительного выбора.
                    Err(error) if error.kind() == ErrorKind::InvalidData => {}
                    Err(_) => return Err(StoreError),
                }
            }
            *existing = record.clone();
        } else {
            records.push(record.clone());
        }
        Self::write(&self.path, &records)
    }

    /// Под блокировкой удаляет аккаунт. Если его уже нет, запись файла не нужна.
    fn remove(&self, account_id: &AccountId) -> Result<(), StoreError> {
        let _guard = self.write_lock.lock().map_err(|_| StoreError)?;
        let mut records = self.read()?;
        let previous_count = records.len();
        records.retain(|record| &record.context.account_id != account_id);
        // Удаляем выбор до записи списка, пока на диске ещё есть отметка о выходе.
        // Повреждённая настройка не должна мешать очистке самой сессии.
        if self.read_preference().ok().flatten().as_ref() == Some(account_id) {
            self.remove_preference()?;
        }
        if previous_count == records.len() {
            return Ok(());
        }
        Self::write(&self.path, &records)
    }

    /// Читает настройку отдельно, чтобы её повреждение не блокировало загрузку аккаунтов.
    fn preferred_account(&self) -> Result<Option<AccountId>, StoreError> {
        let _guard = self.write_lock.lock().map_err(|_| StoreError)?;
        self.live_preference()
    }

    /// Атомарно заменяет выбранный аккаунт под общей блокировкой записи профиля.
    fn save_preferred_account(&self, account_id: &AccountId) -> Result<(), StoreError> {
        let _guard = self.write_lock.lock().map_err(|_| StoreError)?;
        Self::write(&self.preference_path, account_id)
    }

    /// Заполняет выбор при выходе, сохраняя уже выбранный действующий аккаунт.
    fn save_fallback_account(&self, account_id: &AccountId) -> Result<AccountId, StoreError> {
        let _guard = self.write_lock.lock().map_err(|_| StoreError)?;
        if let Some(preferred) = self.live_preference()? {
            return Ok(preferred);
        }
        Self::write(&self.preference_path, account_id)?;
        Ok(account_id.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::OwnerContext;

    /// Готовит запись аккаунта с заданным идентификатором для тестов.
    fn account(id: &str) -> AccountRecord {
        AccountRecord {
            push_login: None,
            context: OwnerContext {
                account_id: AccountId(id.to_owned()),
                server: "https://workspace.example.test".to_owned(),
                organization_id: "test-organization".to_owned(),
                project_id: "test-project".to_owned(),
                user_id: id.to_owned(),
            },
            login: Some(id.to_owned()),
            secret_key: format!("key-{id}"),
            signed_out: false,
            retired_secret_keys: Vec::new(),
            displaced_push_logins: Vec::new(),
        }
    }

    /// Проверяет сохранение изменений и удаления между открытиями хранилища.
    #[test]
    fn persists_account_updates_and_removal_across_opens() {
        let directory = tempfile::tempdir().unwrap();
        let mut first = account("first");
        first.login = None; // У старой записи такого поля ещё нет.
        let mut second = account("second");

        {
            let store = JsonAccountStore::open(directory.path()).unwrap();
            store.save(&first).unwrap();
            store.save(&second).unwrap();
            second.retired_secret_keys.push(second.secret_key.clone());
            second.secret_key = "key-second-new".to_owned();
            second.signed_out = true;
            store.save(&second).unwrap();
        }

        let store = JsonAccountStore::open(directory.path()).unwrap();
        assert_eq!(store.load().unwrap(), vec![first.clone(), second.clone()]);
        store.remove(&first.context.account_id).unwrap();
        store.remove(&first.context.account_id).unwrap();
        drop(store);

        let store = JsonAccountStore::open(directory.path()).unwrap();
        assert_eq!(store.load().unwrap(), vec![second]);
    }

    /// Проверяет восстановление последнего выбора и независимость записей от повреждённой настройки.
    #[test]
    fn restores_last_preferred_account_after_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let first = account("first");
        let second = account("second");
        {
            let store = JsonAccountStore::open(directory.path()).unwrap();
            assert_eq!(store.preferred_account().unwrap(), None);
            store.save(&first).unwrap();
            store.save(&second).unwrap();
            store
                .save_preferred_account(&first.context.account_id)
                .unwrap();
            store
                .save_preferred_account(&second.context.account_id)
                .unwrap();
        }

        let store = JsonAccountStore::open(directory.path()).unwrap();
        assert_eq!(
            store.preferred_account().unwrap(),
            Some(second.context.account_id.clone())
        );
        fs::write(&store.preference_path, b"invalid preference").unwrap();
        assert!(store.preferred_account().is_err());
        assert_eq!(store.load().unwrap(), vec![first.clone(), second]);
        store
            .save_preferred_account(&first.context.account_id)
            .unwrap();
        assert_eq!(
            store.preferred_account().unwrap(),
            Some(first.context.account_id)
        );
    }

    /// Подчищает выбор, оставленный старой версией после удаления аккаунта.
    #[test]
    fn preferred_account_clears_missing_record_on_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let missing = account("removed");
        let remaining = account("remaining");
        {
            let store = JsonAccountStore::open(directory.path()).unwrap();
            store.save(&remaining).unwrap();
            JsonAccountStore::write(&store.preference_path, &missing.context.account_id).unwrap();
        }

        let store = JsonAccountStore::open(directory.path()).unwrap();
        assert_eq!(store.preferred_account().unwrap(), None);
        assert!(!store.preference_path.exists());
        assert_eq!(store.load().unwrap(), vec![remaining]);
    }

    /// Проверяет, что второй экземпляр не получит доступ до закрытия первого.
    #[test]
    fn refuses_second_process_lock_until_first_store_closes() {
        let directory = tempfile::tempdir().unwrap();
        let first = JsonAccountStore::open(directory.path()).unwrap();
        let Err(error) = JsonAccountStore::open(directory.path()) else {
            panic!("a second writer acquired the account lock");
        };
        assert_eq!(error.kind(), ErrorKind::WouldBlock);
        drop(first);
        assert!(JsonAccountStore::open(directory.path()).is_ok());
    }

    /// Проверяет, что повреждённый JSON не затирается при неудачном обновлении.
    #[test]
    fn invalid_metadata_is_preserved_if_update_cannot_read_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("accounts.json");
        fs::write(&path, b"invalid metadata").unwrap();
        let store = JsonAccountStore::open(directory.path()).unwrap();
        assert!(store.load().is_err());
        assert!(store.save(&account("first")).is_err());
        assert_eq!(fs::read(path).unwrap(), b"invalid metadata");
    }
}

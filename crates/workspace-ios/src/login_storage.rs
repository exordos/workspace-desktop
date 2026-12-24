//! Держит записи аккаунтов и секреты в памяти процесса на этапе первого входа.
//! Сначала описаны операции с записями, затем операции с токенами.

use std::{
    collections::HashMap,
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

use workspace_core::{
    auth::{AccountRecord, AccountStore, SecretStore, StoreError},
    context::AccountId,
};

/// Временные хранилища для Auth до подключения системных адаптеров.
#[derive(Default)]
pub(crate) struct LoginStorage {
    pub(crate) fail_save: AtomicBool, // Имитирует сбой записи аккаунта в тестах смены проекта.
    accounts: Mutex<HashMap<AccountId, AccountRecord>>, // Записи аккаунтов без токенов.
    secrets: Mutex<HashMap<String, String>>, // Токены обновления по ключам Auth.
}

impl AccountStore for LoginStorage {
    /// Загружает записи текущего процесса.
    fn load(&self) -> Result<Vec<AccountRecord>, StoreError> {
        Ok(self
            .accounts
            .lock()
            .map_err(|_| StoreError)?
            .values()
            .cloned()
            .collect())
    }

    /// Сохраняет запись по идентификатору аккаунта.
    fn save(&self, record: &AccountRecord) -> Result<(), StoreError> {
        if self.fail_save.load(Ordering::SeqCst) {
            return Err(StoreError);
        }
        self.accounts
            .lock()
            .map_err(|_| StoreError)?
            .insert(record.context.account_id.clone(), record.clone());
        Ok(())
    }

    /// Удаляет запись аккаунта, если она есть.
    fn remove(&self, account_id: &AccountId) -> Result<(), StoreError> {
        self.accounts
            .lock()
            .map_err(|_| StoreError)?
            .remove(account_id);
        Ok(())
    }
}

impl SecretStore for LoginStorage {
    /// Читает токен, сохранённый Auth под указанным ключом.
    fn load(&self, key: &str) -> Result<Option<String>, StoreError> {
        Ok(self
            .secrets
            .lock()
            .map_err(|_| StoreError)?
            .get(key)
            .cloned())
    }

    /// Сохраняет токен в памяти процесса.
    fn save(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.secrets
            .lock()
            .map_err(|_| StoreError)?
            .insert(key.to_owned(), value.to_owned());
        Ok(())
    }

    /// Удаляет токен, если он ещё есть в памяти.
    fn remove(&self, key: &str) -> Result<(), StoreError> {
        self.secrets.lock().map_err(|_| StoreError)?.remove(key);
        Ok(())
    }
}

//! Сохраняет UUID и отметки об отзыве отдельно от приватных ключей превью.
//! Запись об отзыве остаётся в хранилище до подтверждённого DELETE.

use std::collections::BTreeMap;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use hpke::{Deserializable, Kem, Serializable, kem::X25519HkdfSha256};
use ring::rand::{SecureRandom, SystemRandom};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    auth::{SecretStore, StoreError},
    context::OwnerContext,
};

/// Публичные поля, которые используются только для регистрации.
pub(super) struct Registration {
    pub(super) id: Uuid,           // UUID регистрации приложения.
    pub(super) key_id: Uuid,       // UUID приватного ключа превью.
    pub(super) public_key: String, // X25519 в base64url без заполнения.
}

/// Сохраняемые данные владельца без токенов и ключей.
#[derive(Default, Deserialize, Serialize)]
struct Entries {
    login: Option<Uuid>, // UUID сохранённого входа, которому принадлежат действующие записи.
    active: BTreeMap<String, Uuid>, // Идентификатор приложения и его действующий UUID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    fcm_installations: BTreeMap<String, Uuid>, // Последний UUID Workspace для FCM каждого приложения.
    pending: Vec<Uuid>, // Отозванные UUID, для которых нужно подтвердить DELETE.
}

/// Открытый журнал одного пользователя, сервера, организации и проекта.
pub(super) struct Journal<'a> {
    store: &'a dyn SecretStore, // Записи размещаются в системном защищённом хранилище.
    key: String,                // Стабильный адрес журнала владельца.
    entries: Entries,           // Загруженное состояние регистрации.
}

impl<'a> Journal<'a> {
    /// Читает журнал точного владельца. Адрес вычисляется из сериализованного контекста.
    pub(super) fn load(
        store: &'a dyn SecretStore,
        owner: &OwnerContext,
    ) -> Result<Self, StoreError> {
        let owner = serde_json::to_vec(owner).map_err(|_| StoreError)?;
        let key = format!(
            "push-journal:{}",
            Uuid::new_v5(&Uuid::NAMESPACE_URL, &owner)
        );
        let entries = store
            .load(&key)?
            .map(|value| serde_json::from_str(&value).map_err(|_| StoreError))
            .transpose()?
            .unwrap_or_default();
        Ok(Self {
            store,
            key,
            entries,
        })
    }

    /// При новом входе отзывает записи, которые могли остаться после сбоя хранилища при выходе.
    pub(super) fn adopt_login(&mut self, login: Uuid) -> Result<(), StoreError> {
        if self.entries.login != Some(login) {
            self.retire(None)?;
            self.entries.login = Some(login);
        }
        Ok(())
    }

    /// Сохраняет UUID до записи ключа и первого PUT. Сбой сохраняет тот же UUID для повтора.
    pub(super) fn registration(
        &mut self,
        application_id: &str,
    ) -> Result<Registration, StoreError> {
        let id = match self.entries.active.get(application_id) {
            Some(id) => *id,
            None => {
                let id = Uuid::new_v4();
                self.entries.active.insert(application_id.to_owned(), id);
                self.save()?;
                id
            }
        };
        let key = self.preview_key(id);
        let encoded = match self.store.load(&key)? {
            Some(encoded) => Zeroizing::new(encoded),
            None => {
                let mut private = Zeroizing::new([0_u8; 32]);
                SystemRandom::new()
                    .fill(private.as_mut())
                    .map_err(|_| StoreError)?;
                let encoded_private = Zeroizing::new(URL_SAFE_NO_PAD.encode(private.as_ref()));
                let encoded =
                    Zeroizing::new(format!("{}:{}", Uuid::new_v4(), encoded_private.as_str()));
                self.store.save(&key, &encoded)?;
                encoded
            }
        };
        let (key_id, private) = encoded.split_once(':').ok_or(StoreError)?;
        let key_id = Uuid::parse_str(key_id).map_err(|_| StoreError)?;
        let mut private_bytes = Zeroizing::new([0_u8; 32]);
        let length = URL_SAFE_NO_PAD
            .decode_slice(private, private_bytes.as_mut())
            .map_err(|_| StoreError)?;
        if length != private_bytes.len() {
            return Err(StoreError);
        }
        let private = <X25519HkdfSha256 as Kem>::PrivateKey::from_bytes(private_bytes.as_ref())
            .map_err(|_| StoreError)?;
        let public = X25519HkdfSha256::sk_to_pk(&private);
        Ok(Registration {
            id,
            key_id,
            public_key: URL_SAFE_NO_PAD.encode(public.to_bytes()),
        })
    }

    /// Меняет UUID регистрации при переходе на другую установку Workspace по тому же адресу.
    pub(super) fn adopt_fcm_installation(
        &mut self,
        application_id: &str,
        installation: Uuid,
    ) -> Result<(), StoreError> {
        if self.entries.fcm_installations.get(application_id) == Some(&installation) {
            return Ok(());
        }
        self.retire(Some(application_id))?;
        self.entries
            .fcm_installations
            .insert(application_id.to_owned(), installation);
        self.save()
    }

    /// Сначала сохраняет отзыв. После этого UUID уже не может использоваться для нового PUT.
    pub(super) fn retire(&mut self, application_id: Option<&str>) -> Result<(), StoreError> {
        let before = self.entries.pending.len();
        let installations = self.entries.fcm_installations.len();
        if let Some(application_id) = application_id {
            self.entries.fcm_installations.remove(application_id);
            self.entries
                .pending
                .extend(self.entries.active.remove(application_id));
        } else {
            self.entries.fcm_installations.clear();
            self.entries
                .pending
                .extend(std::mem::take(&mut self.entries.active).into_values());
        }
        if self.entries.pending.len() != before
            || self.entries.fcm_installations.len() != installations
        {
            self.save()?;
        }
        Ok(())
    }

    /// Проверяет, нужен ли токен этого владельца, чтобы снять действующие или ожидающие UUID.
    pub(super) fn needs_removal(&self, login: Uuid) -> bool {
        !self.entries.pending.is_empty()
            || (self.entries.login == Some(login) && !self.entries.active.is_empty())
    }

    /// Сверяет UUID входа, чтобы не отозвать новую запись того же владельца.
    pub(super) fn retire_login(&mut self, login: Uuid) -> Result<(), StoreError> {
        if self.entries.login == Some(login) {
            self.retire(None)?;
        }
        Ok(())
    }

    /// Удаляет ключи отозванных UUID. Повтор после прерванного выхода безопасен.
    pub(super) fn forget_keys(&self) -> Result<(), StoreError> {
        for id in &self.entries.pending {
            self.store.remove(&self.preview_key(*id))?;
        }
        Ok(())
    }

    /// Возвращает список UUID, снятие которых ещё не удалось подтвердить.
    pub(super) fn pending(&self) -> &[Uuid] {
        &self.entries.pending
    }

    /// Сохраняет подтверждение удаления, полученное от сервера исходного владельца.
    pub(super) fn confirm_removal(&mut self, id: Uuid) -> Result<(), StoreError> {
        // Если локальное удаление ключа не подтвердилось, UUID остаётся для повторной очистки.
        self.store.remove(&self.preview_key(id))?;
        self.entries.pending.retain(|pending| *pending != id);
        self.save()
    }

    /// Записывает журнал целиком. Пустая запись больше не нужна.
    fn save(&self) -> Result<(), StoreError> {
        if self.entries.active.is_empty()
            && self.entries.pending.is_empty()
            && self.entries.fcm_installations.is_empty()
        {
            self.store.remove(&self.key)
        } else {
            let value = serde_json::to_string(&self.entries).map_err(|_| StoreError)?;
            self.store.save(&self.key, &value)
        }
    }

    /// Привязывает адрес секрета к исходному владельцу и UUID его регистрации.
    fn preview_key(&self, id: Uuid) -> String {
        format!("{}:preview:{id}", self.key)
    }
}

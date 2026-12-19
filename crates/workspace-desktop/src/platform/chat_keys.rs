//! Подключает ключи чата к защищённому хранилищу ОС и хранит UUID локального устройства.
//! Изолированный профиль использует отдельное хранилище в памяти.

use std::{
    fs,
    io::{self, Write},
    path::Path,
};

#[cfg(target_os = "macos")]
use security_framework::passwords::{get_generic_password, set_generic_password};
use uuid::Uuid;
use workspace_core::messenger::encryption::{
    KeyStoreError,
    store::{ChatKeyRecords, MemoryChatKeyRecords, StoredChatKeys},
};
use zeroize::Zeroizing;

#[cfg(not(target_os = "macos"))]
use super::protected::ProtectedRecords;

const SERVICE: &str = "com.workspace.desktop.chat-keys";
#[cfg(target_os = "macos")]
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

/// Системные записи Desktop с прежним именем службы и форматом.
enum PlatformRecords {
    #[cfg(target_os = "macos")]
    Keychain, // Системный Keychain macOS.
    #[cfg(not(target_os = "macos"))]
    Protected(ProtectedRecords), // Защищённое хранилище пользователя ОС.
}

impl ChatKeyRecords for PlatformRecords {
    /// Читает запись из системного хранилища.
    fn read(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, KeyStoreError> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Keychain => match get_generic_password(SERVICE, account) {
                Ok(value) => Ok(Some(Zeroizing::new(value))),
                Err(error) if error.code() == ITEM_NOT_FOUND => Ok(None),
                Err(_) => Err(KeyStoreError),
            },
            #[cfg(not(target_os = "macos"))]
            Self::Protected(records) => records.read(account).map_err(|_| KeyStoreError),
        }
    }

    /// Заменяет целую системную запись.
    fn write(&mut self, account: &str, data: &[u8]) -> Result<(), KeyStoreError> {
        match self {
            #[cfg(target_os = "macos")]
            Self::Keychain => {
                set_generic_password(SERVICE, account, data).map_err(|_| KeyStoreError)
            }
            #[cfg(not(target_os = "macos"))]
            Self::Protected(records) => records.write(account, data).map_err(|_| KeyStoreError),
        }
    }
}

/// Создаёт адаптер ключей Desktop для рабочего или изолированного профиля.
pub(crate) struct ProfileChatKeys;

impl ProfileChatKeys {
    /// Подключает системный Keychain.
    #[cfg(target_os = "macos")]
    pub(crate) fn keychain() -> StoredChatKeys {
        StoredChatKeys::new(PlatformRecords::Keychain)
    }

    /// Открывает защищённое хранилище рабочего профиля.
    pub(crate) fn open(_profile: &Path) -> StoredChatKeys {
        #[cfg(target_os = "macos")]
        return Self::keychain();
        #[cfg(not(target_os = "macos"))]
        StoredChatKeys::new(PlatformRecords::Protected(ProtectedRecords::new(
            _profile, SERVICE,
        )))
    }

    /// Создаёт отдельное хранилище для тестового профиля.
    pub(crate) fn temporary() -> StoredChatKeys {
        StoredChatKeys::new(MemoryChatKeyRecords::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use workspace_core::{
        context::OwnerContext,
        messenger::encryption::{
            ChatKeyAddress, ChatKeyStore, GroupKey,
            key_exchange::{KeyRequestCompletion, KeyRequestOutcome, StoredKeyRequest},
        },
    };

    /// Сохраняет UUID через повторное открытие профиля и отделяет другой профиль.
    #[test]
    fn device_id_belongs_to_the_profile() {
        let original = tempfile::tempdir().unwrap();
        let other = tempfile::tempdir().unwrap();
        let id = device_id(original.path()).unwrap();
        assert_eq!(device_id(original.path()).unwrap(), id);
        assert_ne!(device_id(other.path()).unwrap(), id);
    }

    /// Готовит адрес защищённой записи, который легко сменить по отдельному измерению.
    fn address() -> ChatKeyAddress {
        ChatKeyAddress {
            owner: OwnerContext {
                account_id: workspace_core::context::AccountId("A".into()),
                server: "https://workspace.test".into(),
                organization_id: "org".into(),
                project_id: "project".into(),
                user_id: Uuid::from_u128(1).to_string(),
            },
            device_id: Uuid::from_u128(2),
            stream_id: Uuid::from_u128(3),
            key_id: Uuid::from_u128(4),
        }
    }

    /// Проверяет запись, повторное открытие и удаление в настоящей связке ключей.
    #[test]
    #[ignore = "требует разблокированную связку ключей macOS"]
    #[cfg(target_os = "macos")]
    fn keychain_roundtrip_uses_isolated_address() {
        struct TestItem(String);
        impl Drop for TestItem {
            /// Удаляет только синтетическую запись этого вызова, в том числе при сбое проверки.
            fn drop(&mut self) {
                let _ = security_framework::passwords::delete_generic_password(SERVICE, &self.0);
            }
        }

        let mut target = address();
        target.device_id = Uuid::new_v4();
        let item = TestItem(
            serde_json::to_string(&(
                "v1",
                &target.owner.account_id.0,
                &target.owner.server,
                &target.owner.organization_id,
                &target.owner.project_id,
                &target.owner.user_id,
                target.device_id,
                target.stream_id,
            ))
            .unwrap(),
        );
        let key = GroupKey::from_bytes([7; 32]);
        ProfileChatKeys::keychain().save(&target, &key).unwrap();
        let reopened = ProfileChatKeys::keychain();
        assert!(
            reopened
                .load(&target)
                .unwrap()
                .is_some_and(|value| { value.as_bytes() == key.as_bytes() })
        );
        reopened.remove(&target).unwrap();
        assert!(ProfileChatKeys::keychain().load(&target).unwrap().is_none());
        drop(item);
    }

    /// Проверяет закрытую подготовку, приоритет последней отправки и отсутствие повторного открытия после удаления.
    #[test]
    fn staged_keys_only_open_after_confirmation_and_cannot_reappear() {
        let store = ProfileChatKeys::temporary();
        let staged = address();
        let key = GroupKey::from_bytes([7; 32]);
        let mut other = staged.clone();
        other.key_id = Uuid::from_u128(9);
        store.stage_lifecycle_key(&staged, &key).unwrap();
        assert!(store.has_staged_lifecycle_key(&staged).unwrap());
        assert!(store.load(&staged).unwrap().is_none());
        assert!(
            store
                .list(&staged.owner, staged.device_id, staged.stream_id)
                .unwrap()
                .is_empty()
        );
        store.save(&other, &key).unwrap();
        assert!(store.activate_staged_lifecycle_key(&staged).unwrap());
        assert!(store.activate_staged_lifecycle_key(&staged).unwrap());
        let keys = || {
            store
                .list(&staged.owner, staged.device_id, staged.stream_id)
                .unwrap()
        };
        let initial = keys()
            .into_iter()
            .find(|item| item.key_id == staged.key_id)
            .unwrap();
        store.mark_for_sending(&staged).unwrap();
        let current = keys()
            .into_iter()
            .find(|item| item.key_id == staged.key_id)
            .unwrap();
        assert_eq!(current.received_order, initial.received_order);
        assert!(current.send_order > current.received_order);
        store.remove(&staged).unwrap();
        assert!(!store.activate_staged_lifecycle_key(&staged).unwrap());
        assert!(store.stage_lifecycle_key(&staged, &key).is_err());
        assert!(store.load(&staged).unwrap().is_none());
    }

    /// Подтверждает одноатомный приём выдачи, очистку пары и защиту от повтора после отзыва.
    #[test]
    fn finishing_request_drops_pair_and_keeps_receipt_after_removal() {
        use workspace_core::messenger::encryption::grant::RequestKeyPair;
        let store = ProfileChatKeys::temporary();
        let target = address();
        let topic = Uuid::from_u128(9);
        let request = StoredKeyRequest {
            canonical_id: Uuid::from_u128(10),
            confirmed_request_id: None,
            device_name: "Desktop".into(),
            pair: RequestKeyPair::from_private_bytes(&[5; 32]).unwrap(),
            recovery: None,
        };
        store.save_request(&target, topic, &request).unwrap();
        let loaded = store.load_request(&target, topic).unwrap().unwrap();
        assert_eq!(loaded.pair.public_key(), request.pair.public_key());
        let mut same_ids_other_device = target.clone();
        same_ids_other_device.device_id = Uuid::from_u128(19);
        assert!(
            store
                .load_request(&same_ids_other_device, topic)
                .unwrap()
                .is_none()
        );
        let receipt = KeyRequestCompletion {
            canonical_id: request.canonical_id,
            request_id: Uuid::new_v5(&topic, request.canonical_id.to_string().as_bytes()),
            response_id: Uuid::from_u128(11),
            outcome: KeyRequestOutcome::Granted,
        };
        let key = GroupKey::from_bytes([7; 32]);
        assert!(
            store
                .complete_request(&target, topic, &receipt, Some(&key))
                .unwrap()
        );
        assert!(store.load_request(&target, topic).unwrap().is_none());
        assert_eq!(
            store.load(&target).unwrap().unwrap().as_bytes(),
            key.as_bytes()
        );
        store.remove(&target).unwrap();
        assert!(
            !store
                .complete_request(&target, topic, &receipt, Some(&key))
                .unwrap()
        );
        assert_eq!(
            store
                .load_request_completion(&target, topic, receipt.request_id)
                .unwrap(),
            Some(receipt)
        );
        assert!(store.load(&target).unwrap().is_none());
    }

    /// Замена сохраняет новый запрос только после совпадения исходной версии и не открывает старую выдачу.
    #[test]
    fn replacing_pending_key_request_requires_exact_stored_revision() {
        use workspace_core::messenger::encryption::{
            grant::RequestKeyPair, key_exchange::KeyRecovery,
        };
        let store = ProfileChatKeys::temporary();
        let target = address();
        let topic = Uuid::from_u128(17);
        let original = StoredKeyRequest {
            canonical_id: Uuid::from_u128(18),
            confirmed_request_id: None,
            device_name: "Desktop".into(),
            pair: RequestKeyPair::from_private_bytes(&[5; 32]).unwrap(),
            recovery: None,
        };
        let replacement = StoredKeyRequest {
            canonical_id: Uuid::from_u128(19),
            confirmed_request_id: None,
            device_name: "Desktop".into(),
            pair: RequestKeyPair::from_private_bytes(&[6; 32]).unwrap(),
            recovery: Some(KeyRecovery {
                message_id: Uuid::from_u128(20),
                ciphertext: "sample".into(),
                previous_key_fingerprint: [9; 32],
            }),
        };
        store.save_request(&target, topic, &original).unwrap();
        assert!(
            !store
                .replace_request(&target, topic, Uuid::new_v4(), &replacement)
                .unwrap()
        );
        assert!(store.save_request(&target, topic, &replacement).is_err());
        assert!(
            store
                .replace_request(&target, topic, original.canonical_id, &replacement)
                .unwrap()
        );
        assert_eq!(
            store
                .load_request(&target, topic)
                .unwrap()
                .unwrap()
                .canonical_id,
            replacement.canonical_id
        );
        let previous = KeyRequestCompletion {
            canonical_id: original.canonical_id,
            request_id: Uuid::new_v5(&topic, original.canonical_id.to_string().as_bytes()),
            response_id: Uuid::from_u128(21),
            outcome: KeyRequestOutcome::Granted,
        };
        assert!(
            !store
                .complete_request(
                    &target,
                    topic,
                    &previous,
                    Some(&GroupKey::from_bytes([7; 32]))
                )
                .unwrap()
        );
        assert!(
            !store
                .replace_request(&target, topic, original.canonical_id, &replacement)
                .unwrap()
        );
        assert!(store.load(&target).unwrap().is_none());
    }
}

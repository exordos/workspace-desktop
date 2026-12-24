//! Хранит транзакционные записи ключей чатов в системном хранилище клиента.
//! Сначала описан адрес записи, затем доступ к хранилищу и операции Core.

use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::Path,
    sync::Mutex,
};

use uuid::Uuid;
use zeroize::Zeroizing;

use super::{
    ChatKeyAddress, ChatKeyStore, GroupKey, HeldChatKey, KeyStoreError,
    key_exchange::{KeyRequestCompletion, KeyRequestOutcome, StoredKeyReply, StoredKeyRequest},
};
use crate::context::OwnerContext;

mod record;
use record::{ChatRecord, Pending};

/// Читает стабильный UUID локального профиля или атомарно создаёт его для нового устройства.
pub fn device_id(directory: &Path) -> io::Result<Uuid> {
    let path = directory.join("chat-device-id");
    let parse = |value: &str| {
        Uuid::parse_str(value.trim())
            .ok()
            .filter(|id| !id.is_nil())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid device UUID"))
    };
    match fs::read_to_string(&path) {
        Ok(value) => parse(&value),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let id = Uuid::new_v4();
            let mut file = tempfile::NamedTempFile::new_in(directory)?;
            writeln!(file, "{id}")?;
            file.as_file().sync_all()?;
            match file.persist_noclobber(&path) {
                Ok(_) => Ok(id),
                Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
                    parse(&fs::read_to_string(path)?)
                }
                Err(error) => Err(error.error),
            }
        }
        Err(error) => Err(error),
    }
}

/// Одна запись на владельца, устройство и чат нужна, чтобы выдача и её квитанция менялись атомарно.
#[derive(Clone, Copy)]
struct Scope<'a> {
    owner: &'a OwnerContext, // Аккаунт, сервер, организация и проект из подтверждённого входа.
    device: Uuid,            // Локальное устройство, не передаёт ключи другим профилям.
    stream: Uuid,            // Точный чат, в котором используются поколения и темы.
}

impl<'a> From<&'a ChatKeyAddress> for Scope<'a> {
    /// Исключает UUID поколения из адреса общей транзакции.
    fn from(address: &'a ChatKeyAddress) -> Self {
        Self {
            owner: &address.owner,
            device: address.device_id,
            stream: address.stream_id,
        }
    }
}

impl Scope<'_> {
    /// Кодирует адрес записи с сохранением границ полей, независимо от символов в имени.
    fn account(self) -> Result<String, KeyStoreError> {
        serde_json::to_string(&(
            "v1",
            &self.owner.account_id.0,
            &self.owner.server,
            &self.owner.organization_id,
            &self.owner.project_id,
            &self.owner.user_id,
            self.device,
            self.stream,
        ))
        .map_err(|_| KeyStoreError)
    }
}

/// Системное хранилище целых защищённых записей клиента.
pub trait ChatKeyRecords: Send {
    /// Читает запись или возвращает None, если она ещё не создана.
    fn read(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, KeyStoreError>;
    /// Атомарно заменяет запись.
    fn write(&mut self, account: &str, data: &[u8]) -> Result<(), KeyStoreError>;
}

/// Хранилище для изолированных профилей и тестов.
#[derive(Default)]
pub struct MemoryChatKeyRecords(HashMap<String, Zeroizing<Vec<u8>>>);

impl ChatKeyRecords for MemoryChatKeyRecords {
    /// Возвращает защищённую рабочую копию записи.
    fn read(&self, account: &str) -> Result<Option<Zeroizing<Vec<u8>>>, KeyStoreError> {
        Ok(self.0.get(account).cloned())
    }

    /// Заменяет запись в памяти текущего профиля.
    fn write(&mut self, account: &str, data: &[u8]) -> Result<(), KeyStoreError> {
        self.0
            .insert(account.to_owned(), Zeroizing::new(data.to_vec()));
        Ok(())
    }
}

/// Общие транзакции ключей поверх платформенного защищённого хранилища.
pub struct StoredChatKeys {
    records: Mutex<Box<dyn ChatKeyRecords>>, // Блокировка покрывает чтение, изменение и запись.
}

impl StoredChatKeys {
    /// Подключает системное хранилище к общему формату записей.
    pub fn new(records: impl ChatKeyRecords + 'static) -> Self {
        Self {
            records: Mutex::new(Box::new(records)),
        }
    }

    /// Читает транзакционный снимок только для запросившего его владельца и устройства.
    fn query<T>(
        &self,
        scope: Scope<'_>,
        read: impl FnOnce(&ChatRecord) -> Result<T, KeyStoreError>,
    ) -> Result<T, KeyStoreError> {
        let records = self.records.lock().map_err(|_| KeyStoreError)?;
        let record = read_chat(records.as_ref(), &scope.account()?)?;
        read(&record)
    }

    /// После изменения пишет весь снимок, а при отказе оставляет старую запись для повтора.
    fn update<T>(
        &self,
        scope: Scope<'_>,
        change: impl FnOnce(&mut ChatRecord) -> Result<(T, bool), KeyStoreError>,
    ) -> Result<T, KeyStoreError> {
        let mut records = self.records.lock().map_err(|_| KeyStoreError)?;
        let account = scope.account()?;
        let mut record = read_chat(records.as_ref(), &account)?;
        let (result, changed) = change(&mut record)?;
        if changed {
            let data = Zeroizing::new(serde_json::to_vec(&record).map_err(|_| KeyStoreError)?);
            records.write(&account, &data)?;
        }
        Ok(result)
    }
}

impl ChatKeyStore for StoredChatKeys {
    /// Загружает только активный ключ; запись подготовки остаётся закрытой.
    fn load(&self, address: &ChatKeyAddress) -> Result<Option<GroupKey>, KeyStoreError> {
        self.query(address.into(), |chat| {
            Ok(chat
                .generations
                .get(&address.key_id)
                .and_then(|key| key.material.as_ref())
                .filter(|key| !key.pending_lifecycle)
                .map(|key| key.secret.group()))
        })
    }

    /// Сохраняет активный ключ и его порядок в той же записи чата.
    fn save(&self, address: &ChatKeyAddress, key: &GroupKey) -> Result<(), KeyStoreError> {
        self.update(address.into(), |chat| {
            chat.put(address.key_id, key, false)?;
            Ok(((), true))
        })
    }

    /// Убирает ключ и ожидающие запросы; повторы завершённых ответов остаются распознаваемыми.
    fn remove(&self, address: &ChatKeyAddress) -> Result<(), KeyStoreError> {
        self.update(address.into(), |chat| {
            let Some(generation) = chat.generations.get_mut(&address.key_id) else {
                return Ok(((), false));
            };
            let had_material = generation.material.take().is_some();
            generation.lifecycle_removed |= had_material;
            let changed = had_material || !generation.requests.is_empty();
            generation.requests.clear();
            Ok(((), changed))
        })
    }

    /// Перечисляет полученные ключи определённого чата и устройства с устойчивым порядком.
    fn list(
        &self,
        owner: &OwnerContext,
        device_id: Uuid,
        stream_id: Uuid,
    ) -> Result<Vec<HeldChatKey>, KeyStoreError> {
        self.query(
            Scope {
                owner,
                device: device_id,
                stream: stream_id,
            },
            |chat| {
                Ok(chat
                    .generations
                    .iter()
                    .filter_map(|(&key_id, generation)| {
                        let key = generation
                            .material
                            .as_ref()
                            .filter(|key| !key.pending_lifecycle)?;
                        Some(HeldChatKey {
                            key_id,
                            send_order: key.send_order,
                            received_order: key.received_order,
                            added_at_unix_ms: key.added_at_unix_ms,
                        })
                    })
                    .collect())
            },
        )
    }

    /// Меняет порядок выбора действующего ключа, когда Core готовит новую отправку.
    fn mark_for_sending(&self, address: &ChatKeyAddress) -> Result<(), KeyStoreError> {
        self.update(address.into(), |chat| {
            let order = chat.next_order()?;
            let key = chat
                .generations
                .get_mut(&address.key_id)
                .and_then(|entry| entry.material.as_mut())
                .filter(|key| !key.pending_lifecycle)
                .ok_or(KeyStoreError)?;
            key.send_order = order;
            Ok(((), true))
        })
    }

    /// Оставляет подготовленный ключ закрытым до подтверждения размещения или ротации.
    fn stage_lifecycle_key(
        &self,
        address: &ChatKeyAddress,
        key: &GroupKey,
    ) -> Result<(), KeyStoreError> {
        self.update(address.into(), |chat| {
            if let Some(generation) = chat.generations.get(&address.key_id) {
                if generation.lifecycle_removed {
                    return Err(KeyStoreError);
                }
                if generation.material.is_some() {
                    return Ok(((), false));
                }
            }
            chat.put(address.key_id, key, true)?;
            Ok(((), true))
        })
    }

    /// Проверяет, осталась ли подготовленная запись до сетевого подтверждения.
    fn has_staged_lifecycle_key(&self, address: &ChatKeyAddress) -> Result<bool, KeyStoreError> {
        self.query(address.into(), |chat| {
            Ok(chat
                .generations
                .get(&address.key_id)
                .and_then(|key| key.material.as_ref())
                .is_some_and(|key| key.pending_lifecycle))
        })
    }

    /// Открывает текущую подготовку. Когда ключ уже удалён, не создаёт его из квитанций.
    fn activate_staged_lifecycle_key(
        &self,
        address: &ChatKeyAddress,
    ) -> Result<bool, KeyStoreError> {
        self.update(address.into(), |chat| {
            let Some(key) = chat
                .generations
                .get_mut(&address.key_id)
                .and_then(|key| key.material.as_mut())
            else {
                return Ok((false, false));
            };
            let changed = std::mem::replace(&mut key.pending_lifecycle, false);
            Ok((true, changed))
        })
    }

    /// Возвращает пару и идентификаторы для неизменяемого запроса той же темы.
    fn load_request(
        &self,
        address: &ChatKeyAddress,
        topic_id: Uuid,
    ) -> Result<Option<StoredKeyRequest>, KeyStoreError> {
        self.query(address.into(), |chat| {
            chat.generations
                .get(&address.key_id)
                .and_then(|entry| entry.requests.get(&topic_id))
                .map(Pending::open)
                .transpose()
        })
    }

    /// Сохраняет подготовку или подтверждает тот же запрос, если его не отменили.
    fn save_request(
        &self,
        address: &ChatKeyAddress,
        topic_id: Uuid,
        request: &StoredKeyRequest,
    ) -> Result<(), KeyStoreError> {
        self.update(address.into(), |chat| {
            let public_id = Uuid::new_v5(&topic_id, request.canonical_id.to_string().as_bytes());
            if request.canonical_id.is_nil()
                || request
                    .confirmed_request_id
                    .is_some_and(|id| id != public_id)
            {
                return Err(KeyStoreError);
            }
            let entry = chat.generations.entry(address.key_id).or_default();
            if let Some(known) = entry.requests.get(&topic_id) {
                if !known.matches(request) {
                    return Err(KeyStoreError);
                }
            } else if request.confirmed_request_id.is_some() {
                return Err(KeyStoreError);
            }
            entry.requests.insert(topic_id, Pending::new(request));
            Ok(((), true))
        })
    }

    /// Заменяет только точную прежнюю попытку восстановления в одной записи защищённого чата.
    fn replace_request(
        &self,
        address: &ChatKeyAddress,
        topic_id: Uuid,
        expected_canonical_id: Uuid,
        request: &StoredKeyRequest,
    ) -> Result<bool, KeyStoreError> {
        if request.canonical_id.is_nil()
            || request.canonical_id == expected_canonical_id
            || request.confirmed_request_id.is_some()
            || request.recovery.is_none()
        {
            return Err(KeyStoreError);
        }
        self.update(address.into(), |chat| {
            let Some(entry) = chat.generations.get_mut(&address.key_id) else {
                return Ok((false, false));
            };
            let Some(current) = entry.requests.get_mut(&topic_id) else {
                return Ok((false, false));
            };
            if current.canonical_id != expected_canonical_id {
                return Ok((false, false));
            }
            *current = Pending::new(request);
            Ok((true, true))
        })
    }

    /// Возвращает квитанцию закрытого запроса даже после удаления ключа и повторной доставки ответа.
    fn load_request_completion(
        &self,
        address: &ChatKeyAddress,
        topic_id: Uuid,
        request_id: Uuid,
    ) -> Result<Option<KeyRequestCompletion>, KeyStoreError> {
        self.query(address.into(), |chat| {
            Ok(chat
                .generations
                .get(&address.key_id)
                .and_then(|entry| entry.receipts.get(&topic_id))
                .and_then(|topic| topic.get(&request_id))
                .copied())
        })
    }

    /// Одной транзакцией заменяет запрос квитанцией, сохраняет ключ и прекращает хранить приватную пару.
    fn complete_request(
        &self,
        address: &ChatKeyAddress,
        topic_id: Uuid,
        receipt: &KeyRequestCompletion,
        grant: Option<&GroupKey>,
    ) -> Result<bool, KeyStoreError> {
        self.update(address.into(), |chat| {
            if grant.is_some() != (receipt.outcome == KeyRequestOutcome::Granted)
                || Uuid::new_v5(&topic_id, receipt.canonical_id.to_string().as_bytes())
                    != receipt.request_id
            {
                return Err(KeyStoreError);
            }
            let pending = chat
                .generations
                .get(&address.key_id)
                .and_then(|entry| entry.requests.get(&topic_id));
            if !pending.is_some_and(|pending| {
                pending.canonical_id == receipt.canonical_id
                    && pending
                        .confirmed_request_id
                        .is_none_or(|id| id == receipt.request_id)
            }) {
                return Ok((false, false));
            }
            if let Some(key) = grant {
                chat.put(address.key_id, key, false)?;
            }
            let entry = chat.generations.entry(address.key_id).or_default();
            entry.requests.remove(&topic_id);
            entry
                .receipts
                .entry(topic_id)
                .or_default()
                .insert(receipt.request_id, *receipt);
            Ok((true, true))
        })
    }

    /// Восстанавливает точный подготовленный ответ на исходный публичный запрос.
    fn load_reply(
        &self,
        address: &ChatKeyAddress,
        topic_id: Uuid,
        request_id: Uuid,
    ) -> Result<Option<StoredKeyReply>, KeyStoreError> {
        self.query(address.into(), |chat| {
            Ok(chat
                .generations
                .get(&address.key_id)
                .and_then(|entry| entry.replies.get(&topic_id))
                .and_then(|topic| topic.get(&request_id))
                .cloned())
        })
    }

    /// Записывает подготовленный ответ перед первым POST, не заменяя его на повторе.
    fn save_reply(
        &self,
        address: &ChatKeyAddress,
        topic_id: Uuid,
        request_id: Uuid,
        reply: &StoredKeyReply,
    ) -> Result<(), KeyStoreError> {
        self.update(address.into(), |chat| {
            use std::collections::hash_map::Entry;
            let replies = chat
                .generations
                .entry(address.key_id)
                .or_default()
                .replies
                .entry(topic_id)
                .or_default();
            match replies.entry(request_id) {
                Entry::Vacant(slot) => {
                    slot.insert(reply.clone());
                    Ok(((), true))
                }
                Entry::Occupied(known)
                    if known.get().canonical_id == reply.canonical_id
                        && known.get().request_public_key == reply.request_public_key
                        && known.get().key_fingerprint == reply.key_fingerprint
                        && known.get().payload == reply.payload =>
                {
                    Ok(((), false))
                }
                Entry::Occupied(_) => Err(KeyStoreError),
            }
        })
    }
}

/// Читает запись, отличая неизвестный чат от повреждённого значения.
fn read_chat(records: &dyn ChatKeyRecords, account: &str) -> Result<ChatRecord, KeyStoreError> {
    match records.read(account)? {
        Some(secret) => serde_json::from_slice(&secret).map_err(|_| KeyStoreError),
        None => Ok(ChatRecord::default()),
    }
}

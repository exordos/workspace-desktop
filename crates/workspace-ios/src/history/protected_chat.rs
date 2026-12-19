//! Передаёт экрану сведения защищённого канала и команды управления ключами Core.
//! Запросы проверяются отдельно, а изменения выполняются только в выбранном входе.

use futures::{StreamExt, stream};
use uuid::Uuid;
use workspace_core::{
    messenger::encryption::{
        EncryptionActivation,
        key_exchange::{KeyExchange, KeyRequestOutcome, KeyRequestStatus, KeyRequestTarget},
    },
    storage::HistoryScope,
};

use super::{HistoryServices, MobileHistoryError, MobileHistorySubscription};

/// Поколение, доступное на этом устройстве.
#[derive(uniffi::Record)]
pub struct MobileChatKey {
    pub id: String,                   // UUID поколения.
    pub current: bool,                // Поколение для новой отправки.
    pub added_at_ms: Option<u64>,     // Время сохранения на устройстве.
    pub announced_at_ms: Option<u64>, // Время объявления сервером.
}

/// Проверенный запрос другого устройства.
#[derive(uniffi::Record)]
pub struct MobileChatKeyRequest {
    pub id: String,                         // UUID сообщения запроса.
    pub key_id: String,                     // Запрошенное поколение.
    pub device_name: String,                // Имя устройства получателя.
    pub author_id: String,                  // Подтверждённый автор.
    pub status: MobileChatKeyRequestStatus, // Итог запроса.
    pub can_grant: bool,                    // Core разрешил выдачу.
    pub can_reject: bool,                   // Core разрешил отказ.
}

/// Состояние запроса по данным сервера.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileChatKeyRequestStatus {
    Pending,  // Ответ ещё не подтверждён.
    Granted,  // Ключ выдан.
    Rejected, // В выдаче отказано.
}

/// Сведения для панели защищённого чата.
#[derive(uniffi::Record)]
pub struct MobileProtectedChatInfo {
    pub current_key_id: String,   // Поколение, объявленное сервером.
    pub can_rotate: bool,         // Текущий пользователь может сменить поколение.
    pub keys: Vec<MobileChatKey>, // Локально доступные поколения.
    pub requests: Vec<MobileChatKeyRequest>, // Проверенные запросы устройств.
}

/// Проверяет вход и доступ перед каждой командой панели.
fn context(
    history: &MobileHistorySubscription,
) -> Result<(HistoryServices, EncryptionActivation, HistoryScope), MobileHistoryError> {
    history
        .address
        .confirmed(&history.auth, || ())
        .ok_or(MobileHistoryError::SessionUnavailable)?;
    if *history.close.borrow() || !history.address.visible(&history.auth) {
        return Err(MobileHistoryError::ConversationUnavailable);
    }
    let activation = history
        .address
        .activation
        .clone()
        .ok_or(MobileHistoryError::SessionUnavailable)?;
    if !history.services.encryption.is_active(&activation) {
        return Err(MobileHistoryError::SessionUnavailable);
    }
    Ok((history.services.clone(), activation, history.address.scope))
}

/// Перечитывает все сохранённые запросы и проверяет каждый через Core.
async fn requests(
    services: &HistoryServices,
    activation: &EncryptionActivation,
    scope: HistoryScope,
) -> Result<Vec<MobileChatKeyRequest>, MobileHistoryError> {
    let session = activation.session();
    let mut cursor = None;
    let mut hints = Vec::new();
    loop {
        let page = services
            .sync
            .key_service_requests(&session.owner, session.generation, scope.stream_id, cursor)
            .map_err(|_| MobileHistoryError::MessageUnavailable)?;
        hints.extend(
            page.requests
                .into_iter()
                .filter(|hint| hint.device_id != session.device_id.to_string()),
        );
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    let exchange = KeyExchange::new(
        services.source.clone(),
        services.sync.clone(),
        services.encryption.clone(),
    );
    let rows = stream::iter(hints)
        .map(|hint| {
            let exchange = &exchange;
            async move {
                let target = KeyRequestTarget {
                    stream_id: hint.stream_id,
                    topic_id: hint.topic_id,
                    key_id: hint.key_id,
                };
                let status = exchange
                    .key_request_status(activation, target, hint.request_id)
                    .await
                    .ok()??;
                let (author, status, grant, reject) = match status {
                    KeyRequestStatus::Pending {
                        author_id,
                        capabilities,
                    } => (
                        author_id,
                        MobileChatKeyRequestStatus::Pending,
                        capabilities.can_grant,
                        capabilities.can_reject,
                    ),
                    KeyRequestStatus::Completed { author_id, outcome } => (
                        author_id,
                        match outcome {
                            KeyRequestOutcome::Granted => MobileChatKeyRequestStatus::Granted,
                            KeyRequestOutcome::Rejected => MobileChatKeyRequestStatus::Rejected,
                        },
                        false,
                        false,
                    ),
                };
                Some(MobileChatKeyRequest {
                    id: hint.request_id.to_string(),
                    key_id: hint.key_id.to_string(),
                    device_name: hint.device_name,
                    author_id: author.to_string(),
                    status,
                    can_grant: grant,
                    can_reject: reject,
                })
            }
        })
        .buffered(8)
        .collect::<Vec<_>>()
        .await
        .into_iter()
        .flatten()
        .collect();
    Ok(rows)
}

/// Загружает сведения и права без передачи ключей в Swift.
pub(super) async fn info(
    history: &MobileHistorySubscription,
) -> Result<MobileProtectedChatInfo, MobileHistoryError> {
    let (services, activation, scope) = context(history)?;
    let executor = services
        .read_executor
        .clone()
        .ok_or(MobileHistoryError::WorkerUnavailable)?;
    executor
        .spawn(async move {
            let data = services
                .source
                .local_stream_keys(&services.sync, &activation, scope)
                .await
                .map_err(|_| MobileHistoryError::MessageUnavailable)?;
            let requests = requests(&services, &activation, scope).await?;
            if !services.encryption.is_active(&activation) {
                return Err(MobileHistoryError::SessionUnavailable);
            }
            Ok(MobileProtectedChatInfo {
                current_key_id: data.current_key_id.to_string(),
                can_rotate: data.can_rotate,
                keys: data
                    .keys
                    .into_iter()
                    .map(|key| MobileChatKey {
                        id: key.key_id.to_string(),
                        current: key.key_id == data.current_key_id,
                        added_at_ms: key.added_at_unix_ms,
                        announced_at_ms: data.announced_at.get(&key.key_id).copied(),
                    })
                    .collect(),
                requests,
            })
        })
        .await
        .map_err(|_| MobileHistoryError::WorkerUnavailable)?
}

/// Обрабатывает выбранные запросы по одному, сохраняя результат каждого.
pub(super) async fn respond(
    history: &MobileHistorySubscription,
    ids: Vec<String>,
    grant: bool,
) -> Result<Vec<bool>, MobileHistoryError> {
    let (services, activation, scope) = context(history)?;
    let executor = services
        .read_executor
        .clone()
        .ok_or(MobileHistoryError::WorkerUnavailable)?;
    executor
        .spawn(async move {
            let session = activation.session();
            let mut cursor = None;
            let mut hints = Vec::new();
            loop {
                let page = services
                    .sync
                    .key_service_requests(
                        &session.owner,
                        session.generation,
                        scope.stream_id,
                        cursor,
                    )
                    .map_err(|_| MobileHistoryError::MessageUnavailable)?;
                hints.extend(page.requests);
                cursor = page.next;
                if cursor.is_none() {
                    break;
                }
            }
            let exchange = KeyExchange::new(services.source, services.sync, services.encryption);
            let outcome = if grant {
                KeyRequestOutcome::Granted
            } else {
                KeyRequestOutcome::Rejected
            };
            let results = stream::iter(ids)
                .map(|id| {
                    let exchange = &exchange;
                    let activation = &activation;
                    let hint = hints.iter().find(|hint| hint.request_id.to_string() == id);
                    async move {
                        let Some(hint) = hint else { return false };
                        let target = KeyRequestTarget {
                            stream_id: hint.stream_id,
                            topic_id: hint.topic_id,
                            key_id: hint.key_id,
                        };
                        exchange
                            .respond_to_key_request(activation, target, hint.request_id, outcome)
                            .await
                            .is_ok()
                    }
                })
                .buffered(8)
                .collect()
                .await;
            Ok(results)
        })
        .await
        .map_err(|_| MobileHistoryError::WorkerUnavailable)?
}

/// Подтверждает смену именно того поколения, которое видел владелец.
pub(super) async fn rotate(
    history: &MobileHistorySubscription,
    expected: String,
) -> Result<(), MobileHistoryError> {
    let (services, activation, scope) = context(history)?;
    let expected: Uuid = expected
        .parse()
        .map_err(|_| MobileHistoryError::MessageUnavailable)?;
    let executor = services
        .read_executor
        .clone()
        .ok_or(MobileHistoryError::WorkerUnavailable)?;
    executor
        .spawn(async move {
            let id = services
                .source
                .stage_confirmed_key_rotation(&services.sync, &activation, scope, expected)
                .await
                .map_err(|_| MobileHistoryError::MessageUnavailable)?;
            services
                .source
                .rotate_encrypted_key(&services.sync, &activation, id)
                .await
                .map_err(|_| MobileHistoryError::QueueWriteFailed)?;
            Ok(())
        })
        .await
        .map_err(|_| MobileHistoryError::WorkerUnavailable)?
}

/// Удаляет локальный ключ только после повторной проверки его наличия в этом чате.
pub(super) async fn remove(
    history: &MobileHistorySubscription,
    id: String,
) -> Result<(), MobileHistoryError> {
    let (services, activation, scope) = context(history)?;
    let id: Uuid = id
        .parse()
        .map_err(|_| MobileHistoryError::MessageUnavailable)?;
    let executor = services
        .read_executor
        .clone()
        .ok_or(MobileHistoryError::WorkerUnavailable)?;
    executor
        .spawn(async move {
            let current = services
                .source
                .local_stream_keys(&services.sync, &activation, scope)
                .await
                .map_err(|_| MobileHistoryError::MessageUnavailable)?;
            if !current.keys.iter().any(|key| key.key_id == id) {
                return Err(MobileHistoryError::MessageUnavailable);
            }
            services
                .encryption
                .remove_key(&activation, scope.stream_id, id)
                .map_err(|_| MobileHistoryError::MessageUnavailable)
        })
        .await
        .map_err(|_| MobileHistoryError::WorkerUnavailable)?
}

/// Запрашивает текущее поколение даже при пустой истории.
pub(super) async fn request_current(
    history: &MobileHistorySubscription,
) -> Result<(), MobileHistoryError> {
    let (services, activation, scope) = context(history)?;
    let executor = services
        .read_executor
        .clone()
        .ok_or(MobileHistoryError::WorkerUnavailable)?;
    executor
        .spawn(async move {
            let data = services
                .source
                .local_stream_keys(&services.sync, &activation, scope)
                .await
                .map_err(|_| MobileHistoryError::MessageUnavailable)?;
            let exchange = KeyExchange::new(services.source, services.sync, services.encryption);
            exchange
                .request_key(
                    &activation,
                    KeyRequestTarget {
                        stream_id: scope.stream_id,
                        topic_id: data.topic_id,
                        key_id: data.current_key_id,
                    },
                    "Workspace iOS",
                )
                .await
                .map_err(|_| MobileHistoryError::MessageUnavailable)?;
            Ok(())
        })
        .await
        .map_err(|_| MobileHistoryError::WorkerUnavailable)?
}

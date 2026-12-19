//! Подключает создание защищённого канала и продолжение сохранённой операции Core.
//! Сначала возвращает параметры незавершённых попыток, затем выполняет команды.

use uuid::Uuid;
use workspace_core::messenger::encryption::lifecycle::{EncryptedChannelInput, KeyLifecycleIntent};

use crate::{MobileAuth, MobileCreatedChannel, MobileDirectChatError, OwnerContext};

/// Незавершённое создание канала выбранного аккаунта.
#[derive(uniffi::Record)]
pub struct MobilePendingEncryptedChannel {
    pub operation_id: String, // UUID сохранённой операции.
    pub name: String,         // Название исходной попытки.
    pub description: String,  // Описание исходной попытки.
    pub members: Vec<String>, // UUID приглашённых участников.
}

/// Возвращает сохранённые попытки создания для выбранного входа.
pub(crate) async fn pending(
    auth: &MobileAuth,
    owner: OwnerContext,
    generation: u64,
) -> Result<Vec<MobilePendingEncryptedChannel>, MobileDirectChatError> {
    let (services, activation) = auth.selected_encrypted_services(owner, generation)?;
    let executor = services
        .read_executor
        .clone()
        .ok_or(MobileDirectChatError::Unavailable)?;
    executor
        .spawn(async move {
            let operations = services
                .source
                .pending_key_lifecycle(&services.sync, &activation)
                .map_err(|_| MobileDirectChatError::Unavailable)?;
            Ok(operations
                .into_iter()
                .filter_map(|operation| match operation.intent {
                    KeyLifecycleIntent::CreateChannel(input) => {
                        Some(MobilePendingEncryptedChannel {
                            operation_id: operation.operation_id.to_string(),
                            name: input.name,
                            description: input.description,
                            members: input.members.into_iter().map(|id| id.to_string()).collect(),
                        })
                    }
                    KeyLifecycleIntent::Rotate { .. } => None,
                })
                .collect())
        })
        .await
        .map_err(|_| MobileDirectChatError::Unavailable)?
}

/// Сохраняет намерение до сетевого запроса и возвращает UUID для повтора.
pub(crate) async fn stage(
    auth: &MobileAuth,
    owner: OwnerContext,
    generation: u64,
    name: String,
    description: String,
    members: Vec<String>,
) -> Result<String, MobileDirectChatError> {
    let members = members
        .into_iter()
        .map(|id| id.parse::<Uuid>())
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| MobileDirectChatError::Rejected)?;
    let (services, activation) = auth.selected_encrypted_services(owner, generation)?;
    let executor = services
        .read_executor
        .clone()
        .ok_or(MobileDirectChatError::Unavailable)?;
    executor
        .spawn(async move {
            services
                .source
                .stage_encrypted_channel(
                    &services.sync,
                    &activation,
                    EncryptedChannelInput {
                        name,
                        description,
                        members,
                    },
                )
                .map(|id| id.to_string())
                .map_err(|_| MobileDirectChatError::Rejected)
        })
        .await
        .map_err(|_| MobileDirectChatError::Unavailable)?
}

/// Продолжает ту же попытку после ошибки или перезапуска.
pub(crate) async fn create(
    auth: &MobileAuth,
    owner: OwnerContext,
    generation: u64,
    operation_id: String,
) -> Result<MobileCreatedChannel, MobileDirectChatError> {
    let id = operation_id
        .parse::<Uuid>()
        .map_err(|_| MobileDirectChatError::Rejected)?;
    let (services, activation) = auth.selected_encrypted_services(owner, generation)?;
    let executor = services
        .read_executor
        .clone()
        .ok_or(MobileDirectChatError::Unavailable)?;
    executor
        .spawn(async move {
            let created = services
                .source
                .create_encrypted_channel(&services.sync, &activation, id)
                .await
                .map_err(|_| MobileDirectChatError::Unavailable)?;
            Ok(MobileCreatedChannel {
                stream_id: created.stream_id.to_string(),
                topic_id: created.topic_id.to_string(),
            })
        })
        .await
        .map_err(|_| MobileDirectChatError::Unavailable)?
}

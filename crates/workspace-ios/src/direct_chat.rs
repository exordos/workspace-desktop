//! Передаёт мобильному каталогу сотрудников и открытие лички через общий MessengerSource.

use std::{future::Future, sync::Arc};

use uuid::Uuid;
use workspace_core::{
    auth::{AuthError, IamError},
    context::{OwnerContext as CoreOwnerContext, SessionGeneration},
    directory::UserProfile,
    messenger::{
        catalog::CatalogError,
        creation::{ChannelCreation, ConversationCreationError},
        details::{DetailsError, SidebarDetails},
        sidebar_actions::SidebarStreamAction,
    },
    runtime::SourceError,
};

use crate::{MobileAuth, OwnerContext, history::HistoryServices, mobile_auth::on_worker};

/// Строка выбора сотрудника в текущем проекте.
#[derive(uniffi::Record)]
pub struct MobileDirectChatPeer {
    pub id: String,            // UUID собеседника для команды открытия лички.
    pub display_name: String,  // Имя из каталога, показанное в списке и заголовке.
    pub email: Option<String>, // Адрес из каталога, если он доступен.
}

/// Состояния ошибки, для которых экран выбирает подсказку и действие.
#[derive(Debug, PartialEq, Eq, uniffi::Error)]
pub enum MobileDirectChatError {
    StaleSession, // Профиль закрыт или указанное поколение уже недоступно.
    Archived,     // Для этой пары уже есть архивная личка.
    Rejected,     // Запрос или собеседник отклонён.
    Unavailable,  // Сеть или служба временно недоступна, можно повторить.
}

impl std::fmt::Display for MobileDirectChatError {
    /// Даёт UniFFI краткое описание без данных сотрудника или запроса.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{self:?}")
    }
}

impl std::error::Error for MobileDirectChatError {}

impl From<AuthError> for MobileDirectChatError {
    /// Различает отзыв сессии и временный сбой авторизации.
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::SessionUnavailable
            | AuthError::ReauthenticationRequired
            | AuthError::LogoutPending
            | AuthError::Iam(IamError::ReauthenticationRequired) => Self::StaleSession,
            _ => Self::Unavailable,
        }
    }
}

impl From<DetailsError> for MobileDirectChatError {
    /// Сохраняет отзыв сессии и запрет доступа при чтении каталога.
    fn from(error: DetailsError) -> Self {
        match error {
            DetailsError::Auth(error) => error.into(),
            DetailsError::AccessLost
            | DetailsError::ActionDenied
            | DetailsError::Source(SourceError::Forbidden) => Self::Rejected,
            _ => Self::Unavailable,
        }
    }
}

impl From<ConversationCreationError> for MobileDirectChatError {
    /// Сохраняет архивный результат Core и возможность повтора для той же пары.
    fn from(error: ConversationCreationError) -> Self {
        match error {
            ConversationCreationError::Auth(error) => error.into(),
            ConversationCreationError::Archived => Self::Archived,
            ConversationCreationError::InvalidInput
            | ConversationCreationError::Rejected(_)
            | ConversationCreationError::Source(SourceError::Forbidden) => Self::Rejected,
            ConversationCreationError::Unknown | ConversationCreationError::Source(_) => {
                Self::Unavailable
            }
        }
    }
}

/// Подтверждённый канал и его начальная тема.
#[derive(uniffi::Record)]
pub struct MobileCreatedChannel {
    pub stream_id: String, // UUID канала для адреса истории.
    pub topic_id: String,  // UUID подтверждённой начальной темы.
}

/// Канал из снимка каталога текущего входа.
#[derive(uniffi::Record)]
pub struct MobileCatalogChannel {
    pub id: String,               // UUID канала для открытия и действий.
    pub name: String,             // Название канала.
    pub archived: bool,           // Канал находится в архиве.
    pub topic_id: Option<String>, // Подтверждённая тема по умолчанию, если доступна.
}

impl From<CatalogError> for MobileDirectChatError {
    /// Различает отзыв входа, запрет и временную ошибку каталога.
    fn from(error: CatalogError) -> Self {
        match error {
            CatalogError::Auth(error) => error.into(),
            CatalogError::Source(SourceError::Forbidden) | CatalogError::RestoreRejected(_) => {
                Self::Rejected
            }
            _ => Self::Unavailable,
        }
    }
}

/// Одна подготовленная попытка сохраняет UUID при сетевом повторе.
#[derive(uniffi::Object)]
pub struct MobileChannelCreation {
    attempt: ChannelCreation, // Поля и постоянный UUID попытки Core.
}

/// Режим уведомлений всего канала.
#[derive(Clone, Copy, uniffi::Enum)]
pub enum MobileChannelNotificationMode {
    AllMessages,  // Все сообщения.
    MentionsOnly, // Только упоминания.
    Muted,        // Без уведомлений.
}

/// Подтверждённая привязка участника канала.
#[derive(uniffi::Record)]
pub struct MobileChannelMember {
    pub binding_id: String,   // UUID привязки для удаления.
    pub name: Option<String>, // Имя из каталога, если известно.
    pub role: String,         // Роль из Core.
    pub is_self: bool,        // Текущий пользователь.
    pub can_remove: bool,     // Разрешено удаление.
}

/// Сведения обычного канала для мобильного экрана.
#[derive(uniffi::Record)]
pub struct MobileChannelDetails {
    pub name: String,                                     // Название канала.
    pub description: Option<String>,                      // Описание канала.
    pub notification_mode: MobileChannelNotificationMode, // Личная настройка.
    pub can_add_members: bool,                            // Право приглашения.
    pub members: Vec<MobileChannelMember>,                // Подтверждённые участники.
}

#[uniffi::export]
impl MobileAuth {
    /// Загружает активные и архивные каналы подтверждённого входа.
    pub async fn load_mobile_channels(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<MobileCatalogChannel>, MobileDirectChatError> {
        self.run_direct_chat(
            owner,
            generation,
            |services, owner, generation| async move {
                let catalog = services
                    .source
                    .new_chat_catalog(&services.sync, &owner, generation)
                    .await?;
                Ok(catalog
                    .active
                    .into_iter()
                    .map(|chat| (chat, false))
                    .chain(catalog.archived.into_iter().map(|chat| (chat, true)))
                    .filter(|(chat, _)| !chat.direct)
                    .map(|(chat, archived)| MobileCatalogChannel {
                        id: chat.id.to_string(),
                        name: chat.name,
                        archived,
                        topic_id: chat
                            .metadata
                            .default_topic_id
                            .filter(|id| chat.topics.iter().any(|topic| topic.id == *id))
                            .map(|id| id.to_string()),
                    })
                    .collect())
            },
        )
        .await
    }

    /// Архивирует канал через проверку доступа общего ядра.
    pub async fn archive_mobile_channel(
        &self,
        owner: OwnerContext,
        generation: u64,
        channel_id: String,
    ) -> Result<(), MobileDirectChatError> {
        let id = Uuid::parse_str(&channel_id).map_err(|_| MobileDirectChatError::Rejected)?;
        self.run_direct_chat(
            owner,
            generation,
            move |services, owner, generation| async move {
                services
                    .source
                    .update_sidebar_stream(
                        &services.sync,
                        &owner,
                        generation,
                        id,
                        SidebarStreamAction::Archive,
                    )
                    .await?;
                Ok(())
            },
        )
        .await
    }

    /// Восстанавливает канал с проверкой неоднозначного ответа в Core.
    pub async fn restore_mobile_channel(
        &self,
        owner: OwnerContext,
        generation: u64,
        channel_id: String,
    ) -> Result<(), MobileDirectChatError> {
        let id = Uuid::parse_str(&channel_id).map_err(|_| MobileDirectChatError::Rejected)?;
        self.run_direct_chat(
            owner,
            generation,
            move |services, owner, generation| async move {
                services
                    .source
                    .restore_archived_chat(&services.sync, &owner, generation, id)
                    .await?;
                Ok(())
            },
        )
        .await
    }

    /// Проверяет ввод и сохраняет UUID до первой отправки.
    pub fn prepare_channel_creation(
        &self,
        name: String,
        description: String,
    ) -> Result<Arc<MobileChannelCreation>, MobileDirectChatError> {
        Ok(Arc::new(MobileChannelCreation {
            attempt: ChannelCreation::new(&name, &description)?,
        }))
    }

    /// Повторяет создание с прежним UUID и подтверждает исходную сессию.
    pub async fn create_mobile_channel(
        &self,
        owner: OwnerContext,
        generation: u64,
        attempt: Arc<MobileChannelCreation>,
    ) -> Result<MobileCreatedChannel, MobileDirectChatError> {
        self.run_direct_chat(
            owner,
            generation,
            move |services, owner, generation| async move {
                let created = services
                    .source
                    .create_channel(&services.sync, &owner, generation, &attempt.attempt)
                    .await?;
                Ok(MobileCreatedChannel {
                    stream_id: created.stream_id.to_string(),
                    topic_id: created.topic_id.to_string(),
                })
            },
        )
        .await
    }

    /// Читает всё доступное для поиска множество сотрудников указанного входа.
    pub async fn load_direct_chat_peers(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<MobileDirectChatPeer>, MobileDirectChatError> {
        self.run_direct_chat(
            owner,
            generation,
            |services, owner, generation| async move {
                let peers = services
                    .source
                    .sidebar_directory(&services.sync, &owner, generation)
                    .await?;
                Ok(catalog_rows(peers, Uuid::parse_str(&owner.user_id).ok()))
            },
        )
        .await
    }

    /// Возвращает пользователей подтверждённого состава обычного канала.
    pub async fn mobile_mention_channel_people(
        &self,
        owner: OwnerContext,
        generation: u64,
        channel_id: String,
    ) -> Result<Vec<MobileDirectChatPeer>, MobileDirectChatError> {
        let id = Uuid::parse_str(&channel_id).map_err(|_| MobileDirectChatError::Rejected)?;
        self.run_direct_chat(
            owner,
            generation,
            move |services, owner, generation| async move {
                let details = services
                    .source
                    .sidebar_details(&services.sync, &owner, generation, id)
                    .await?;
                let SidebarDetails::Channel(channel) = details.as_ref() else {
                    return Err(MobileDirectChatError::Rejected);
                };
                if channel.direct_peer.is_some() || channel.encrypted {
                    return Err(MobileDirectChatError::Rejected);
                }
                Ok(channel
                    .members
                    .iter()
                    .filter_map(|member| {
                        let profile = member.profile.as_ref()?;
                        Some(MobileDirectChatPeer {
                            id: member.user_id.to_string(),
                            display_name: profile.display_name.clone(),
                            email: profile.email.clone(),
                        })
                    })
                    .collect())
            },
        )
        .await
    }

    /// Читает сведения обычного канала в текущей сессии.
    pub async fn mobile_channel_details(
        &self,
        owner: OwnerContext,
        generation: u64,
        channel_id: String,
    ) -> Result<MobileChannelDetails, MobileDirectChatError> {
        use workspace_core::messenger::details::StreamNotificationMode;
        let id = Uuid::parse_str(&channel_id).map_err(|_| MobileDirectChatError::Rejected)?;
        self.run_direct_chat(
            owner,
            generation,
            move |services, owner, generation| async move {
                let details = services
                    .source
                    .sidebar_details(&services.sync, &owner, generation, id)
                    .await?;
                let SidebarDetails::Channel(channel) = details.as_ref() else {
                    return Err(MobileDirectChatError::Rejected);
                };
                if channel.direct_peer.is_some() || channel.encrypted {
                    return Err(MobileDirectChatError::Rejected);
                }
                Ok(MobileChannelDetails {
                    name: channel.name.clone(),
                    description: channel.description.clone(),
                    notification_mode: match channel.notification_mode {
                        StreamNotificationMode::AllMessages => {
                            MobileChannelNotificationMode::AllMessages
                        }
                        StreamNotificationMode::MentionsOnly => {
                            MobileChannelNotificationMode::MentionsOnly
                        }
                        StreamNotificationMode::Muted => MobileChannelNotificationMode::Muted,
                    },
                    can_add_members: channel.can_add_members,
                    members: channel
                        .members
                        .iter()
                        .map(|member| MobileChannelMember {
                            binding_id: member.binding_id.to_string(),
                            name: member
                                .profile
                                .as_ref()
                                .map(|profile| profile.display_name.clone()),
                            role: format!("{:?}", member.role),
                            is_self: member.is_self,
                            can_remove: member.can_remove,
                        })
                        .collect(),
                })
            },
        )
        .await
    }

    /// Меняет уведомления обычного канала через Core.
    pub async fn set_mobile_channel_notifications(
        &self,
        owner: OwnerContext,
        generation: u64,
        channel_id: String,
        mode: MobileChannelNotificationMode,
    ) -> Result<(), MobileDirectChatError> {
        use workspace_core::messenger::details::StreamNotificationMode;
        let id = Uuid::parse_str(&channel_id).map_err(|_| MobileDirectChatError::Rejected)?;
        self.run_direct_chat(owner, generation, move |services, owner, generation| async move {
            let details = services.source.sidebar_details(&services.sync, &owner, generation, id).await?;
            if !matches!(details.as_ref(), SidebarDetails::Channel(c) if c.direct_peer.is_none() && !c.encrypted) {
                return Err(MobileDirectChatError::Rejected);
            }
            let mode = match mode {
                MobileChannelNotificationMode::AllMessages => StreamNotificationMode::AllMessages,
                MobileChannelNotificationMode::MentionsOnly => StreamNotificationMode::MentionsOnly,
                MobileChannelNotificationMode::Muted => StreamNotificationMode::Muted,
            };
            services.source.update_sidebar_notifications(&services.sync, &owner, generation, id, mode).await?;
            Ok(())
        }).await
    }

    /// Удаляет чужую привязку после проверки типа канала и права Core.
    pub async fn remove_mobile_channel_member(
        &self,
        owner: OwnerContext,
        generation: u64,
        channel_id: String,
        binding_id: String,
    ) -> Result<(), MobileDirectChatError> {
        let id = Uuid::parse_str(&channel_id).map_err(|_| MobileDirectChatError::Rejected)?;
        let binding = Uuid::parse_str(&binding_id).map_err(|_| MobileDirectChatError::Rejected)?;
        self.run_direct_chat(owner, generation, move |services, owner, generation| async move {
            let details = services.source.sidebar_details(&services.sync, &owner, generation, id).await?;
            if !matches!(details.as_ref(), SidebarDetails::Channel(c) if c.direct_peer.is_none() && !c.encrypted && c.members.iter().any(|m| m.binding_id == binding && !m.is_self && m.can_remove)) {
                return Err(MobileDirectChatError::Rejected);
            }
            services.source.remove_sidebar_member(&services.sync, &owner, generation, id, binding).await?;
            Ok(())
        }).await
    }

    /// Читает право приглашения для активного обычного нативного канала.
    pub async fn can_invite_mobile_channel_member(
        &self,
        owner: OwnerContext,
        generation: u64,
        channel_id: String,
    ) -> Result<bool, MobileDirectChatError> {
        let channel = Uuid::parse_str(&channel_id).map_err(|_| MobileDirectChatError::Rejected)?;
        self.run_direct_chat(
            owner,
            generation,
            move |services, owner, generation| async move {
                let catalog = services
                    .source
                    .new_chat_catalog(&services.sync, &owner, generation)
                    .await?;
                if !catalog
                    .active
                    .iter()
                    .any(|chat| chat.id == channel && !chat.direct && chat.metadata.native_markdown)
                {
                    return Err(MobileDirectChatError::Rejected);
                }
                let details = services
                    .source
                    .sidebar_details(&services.sync, &owner, generation, channel)
                    .await?;
                match details.as_ref() {
                    SidebarDetails::Channel(channel)
                        if channel.direct_peer.is_none() && !channel.encrypted =>
                    {
                        Ok(channel.can_add_members)
                    }
                    _ => Err(MobileDirectChatError::Rejected),
                }
            },
        )
        .await
    }

    /// Приглашает участника обычного канала через проверку прав и обновление Core.
    pub async fn add_mobile_channel_member(
        &self,
        owner: OwnerContext,
        generation: u64,
        channel_id: String,
        peer_id: String,
    ) -> Result<(), MobileDirectChatError> {
        let channel = Uuid::parse_str(&channel_id).map_err(|_| MobileDirectChatError::Rejected)?;
        let peer = Uuid::parse_str(&peer_id).map_err(|_| MobileDirectChatError::Rejected)?;
        self.run_direct_chat(
            owner,
            generation,
            move |services, owner, generation| async move {
                services
                    .source
                    .add_sidebar_members(&services.sync, &owner, generation, channel, &[peer])
                    .await?;
                Ok(())
            },
        )
        .await
    }

    /// Возвращает UUID доступной лички или создаёт её по канонической паре Core.
    pub async fn open_direct_chat_with_peer(
        &self,
        owner: OwnerContext,
        generation: u64,
        peer_id: String,
    ) -> Result<String, MobileDirectChatError> {
        let peer = Uuid::parse_str(&peer_id).map_err(|_| MobileDirectChatError::Rejected)?;
        self.run_direct_chat(
            owner,
            generation,
            move |services, owner, generation| async move {
                let chat = services
                    .source
                    .open_or_create_direct(&services.sync, &owner, generation, peer)
                    .await?;
                Ok(chat.to_string())
            },
        )
        .await
    }
}

impl MobileAuth {
    /// Выполняет REST-команду в Rust и повторно сверяет открытый профиль и поколение.
    pub(crate) async fn run_direct_chat<T, F>(
        &self,
        owner: OwnerContext,
        generation: u64,
        operation: impl FnOnce(HistoryServices, CoreOwnerContext, SessionGeneration) -> F
        + Send
        + 'static,
    ) -> Result<T, MobileDirectChatError>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, MobileDirectChatError>>,
    {
        let owner: CoreOwnerContext = owner.into();
        let generation = SessionGeneration(generation);
        let (_, services) = self
            .direct_chat_services()
            .ok_or(MobileDirectChatError::StaleSession)?;
        let request_owner = owner.clone();
        let result = on_worker(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| MobileDirectChatError::Unavailable)?;
            runtime.block_on(operation(services, request_owner, generation))
        })
        .await
        .unwrap_or(Err(MobileDirectChatError::Unavailable));
        let (auth, _) = self
            .direct_chat_services()
            .ok_or(MobileDirectChatError::StaleSession)?;
        auth.with_confirmed_generation(&owner, generation, || result)?
    }
}

/// Повторяет порядок Desktop и оставляет только возможных собеседников.
fn catalog_rows(
    mut people: Vec<(Uuid, UserProfile)>,
    own: Option<Uuid>,
) -> Vec<MobileDirectChatPeer> {
    people.retain(|(id, _)| !id.is_nil() && Some(*id) != own);
    people.sort_by_cached_key(|(_, profile)| profile.display_name.to_lowercase());
    people
        .into_iter()
        .map(|(id, profile)| MobileDirectChatPeer {
            id: id.to_string(),
            display_name: profile.display_name,
            email: profile.email,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Каталог отбрасывает себя и пустой UUID и сортирует имена без учёта регистра.
    #[test]
    fn catalog_excludes_self_and_nil_and_orders_names() {
        let own = Uuid::from_u128(1);
        let profile = |display_name: &str| UserProfile {
            display_name: display_name.into(),
            email: Some(format!("{display_name}@example.test")),
            presence: None,
            status_text: None,
            status_emoji: None,
            avatar: None,
            created_at: None,
        };
        let rows = catalog_rows(
            vec![
                (Uuid::from_u128(2), profile("Zoe")),
                (own, profile("Me")),
                (Uuid::nil(), profile("Unknown")),
                (Uuid::from_u128(3), profile("alice")),
            ],
            Some(own),
        );
        assert_eq!(
            rows.iter()
                .map(|row| row.display_name.as_str())
                .collect::<Vec<_>>(),
            ["alice", "Zoe"]
        );
        assert_eq!(rows[0].email.as_deref(), Some("alice@example.test"));
    }

    /// Запрет из REST-запроса отличается от временного сбоя чтения.
    #[test]
    fn maps_source_forbidden_to_rejected() {
        for (error, expected) in [
            (SourceError::Forbidden, MobileDirectChatError::Rejected),
            (SourceError::Temporary, MobileDirectChatError::Unavailable),
        ] {
            assert_eq!(
                MobileDirectChatError::from(DetailsError::Source(error)),
                expected
            );
            assert_eq!(
                MobileDirectChatError::from(ConversationCreationError::Source(error)),
                expected
            );
        }
    }

    /// Архив и отзыв поколения получают отдельный результат, таймаут можно повторить.
    #[test]
    fn maps_core_creation_failures() {
        assert_eq!(
            MobileDirectChatError::from(ConversationCreationError::Archived),
            MobileDirectChatError::Archived
        );
        assert_eq!(
            MobileDirectChatError::from(ConversationCreationError::Unknown),
            MobileDirectChatError::Unavailable
        );
        assert_eq!(
            MobileDirectChatError::from(ConversationCreationError::Auth(
                AuthError::SessionUnavailable
            )),
            MobileDirectChatError::StaleSession
        );
    }
}

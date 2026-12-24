//! Передаёт подтверждённую карточку разговора и команды управления его темами.

use workspace_core::messenger::details::DetailsError;
use workspace_core::{
    context::SessionGeneration,
    messenger::details::{
        SidebarDetails, SidebarTopicAction, StreamNotificationMode, StreamRole,
        TopicNotificationMode,
    },
};

use crate::{
    own_profile::OwnProfilePresence,
    profile::WorkspaceProfile,
    sections::{SectionReadError, SectionWriteError, parse_resource},
    session::OwnerContext,
};

/// Подтверждённая карточка разговора и доступные строки его состава.
#[derive(uniffi::Record)]
pub struct ChatDetails {
    pub stream_id: String, // UUID разговора, которому принадлежат темы и участники.
    pub title: String,     // Имя собеседника или название канала.
    pub description: Option<String>, // Доступное описание канала.
    pub direct_peer_id: Option<String>, // UUID собеседника, если это личка.
    pub peer_email: Option<String>, // Доступный адрес подтверждённого профиля собеседника.
    pub peer_status: Option<String>, // Подпись текущего пользовательского статуса.
    pub peer_presence: Option<OwnProfilePresence>, // Последнее известное присутствие обычного собеседника.
    pub encrypted: bool,                           // Канал использует защищённую историю.
    pub color: Option<u32>,                        // Цвет канала RGB, если он задан.
    pub notification_mode: String, // Подтверждённый режим уведомлений всего разговора.
    pub topics: Vec<ChatDetailsTopic>, // Известные Core темы канала.
    pub members: Vec<ChatDetailsMember>, // Состав канала из проверенных привязок.
}

/// Актуальное состояние темы из карточки канала.
#[derive(uniffi::Record)]
pub struct ChatDetailsTopic {
    pub id: String,                               // UUID темы.
    pub title: String,                            // Текущее название.
    pub done: bool,                               // Отметка завершения для всех участников.
    pub notification_mode: ChatTopicNotification, // Личная настройка владельца.
    pub unread_count: u32,                        // Все непрочитанные текущего пользователя.
}

/// Участник разговора, подтверждённый сервером.
#[derive(uniffi::Record)]
pub struct ChatDetailsMember {
    pub user_id: String, // UUID пользователя, которому принадлежит привязка.
    pub display_name: Option<String>, // Имя подтверждённого профиля, если доступно.
    pub role: String,    // Стабильное название известной роли для локализации.
    pub is_self: bool,   // Привязка принадлежит текущему пользователю.
}

/// Режим уведомлений пользователя для конкретной темы.
#[derive(uniffi::Enum)]
pub enum ChatTopicNotification {
    Default, // Наследует настройку канала.
    Mute,    // Отключает уведомления темы.
    Unmute,  // Включает уведомления темы.
    Follow,  // Включает наблюдение за темой.
}

/// Действие над точной темой подтверждённого разговора.
#[derive(uniffi::Enum)]
pub enum ChatTopicAction {
    Rename { title: String },                      // Новое название.
    SetDone { done: bool },                        // Желаемое состояние завершённости.
    Notifications { mode: ChatTopicNotification }, // Личная настройка уведомлений.
    MarkRead,                                      // Отметка прочтения темы владельцем.
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Читает карточку только под действующей сессией владельца из общего кэша Core.
    pub async fn load_chat_details(
        &self,
        owner: OwnerContext,
        generation: u64,
        stream_id: String,
    ) -> Result<ChatDetails, SectionReadError> {
        let services = self.services()?;
        let stream = parse_resource(&stream_id)?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let current = services
            .source
            .sidebar_details(&services.sync, &owner, generation, stream)
            .await?;
        self.services()?;
        Ok(services
            .auth
            .with_confirmed_generation(&owner, generation, || {
                project(stream_id, current.as_ref())
            })?)
    }

    /// Сверяет тему, записывает действие в Core и обновляет подписку каталога.
    pub async fn update_chat_topic(
        &self,
        owner: OwnerContext,
        generation: u64,
        stream_id: String,
        topic_id: String,
        action: ChatTopicAction,
    ) -> Result<(), SectionWriteError> {
        let services = self.services()?;
        let stream = parse_resource(&stream_id)?;
        let topic = parse_resource(&topic_id)?;
        let action = match action {
            ChatTopicAction::Rename { title } if title.trim().is_empty() => {
                return Err(SectionWriteError::InvalidInput);
            }
            ChatTopicAction::Rename { title } => SidebarTopicAction::Rename(title),
            ChatTopicAction::SetDone { done } => SidebarTopicAction::SetDone(done),
            ChatTopicAction::Notifications { mode } => {
                SidebarTopicAction::SetNotifications(mode.into())
            }
            ChatTopicAction::MarkRead => SidebarTopicAction::MarkRead,
        };
        services
            .source
            .update_sidebar_topic(
                &services.sync,
                &owner.into(),
                SessionGeneration(generation),
                stream,
                topic,
                action,
            )
            .await
            .map_err(|error| match error {
                DetailsError::UnknownWrite => SectionWriteError::UnknownOutcome,
                error => error.into(),
            })?;
        self.services()?;
        Ok(())
    }
}

/// Переносит проверенные Core поля без ссылок профиля и сетевых реквизитов.
fn project(stream_id: String, details: &SidebarDetails) -> ChatDetails {
    match details {
        SidebarDetails::Peer(peer) => ChatDetails {
            stream_id,
            title: peer.profile.display_name.clone(),
            description: None,
            direct_peer_id: Some(peer.user_id.to_string()),
            peer_email: peer.profile.email.clone(),
            peer_status: peer.profile.status_label(),
            peer_presence: peer.profile.presence.map(Into::into),
            encrypted: false,
            color: None,
            notification_mode: stream_notification(peer.notification_mode).into(),
            topics: Vec::new(),
            members: Vec::new(),
        },
        SidebarDetails::Channel(channel) => ChatDetails {
            stream_id,
            title: channel.name.clone(),
            description: channel.description.clone(),
            direct_peer_id: channel.direct_peer.map(|id| id.to_string()),
            peer_email: None,
            peer_status: None,
            peer_presence: None,
            encrypted: channel.encrypted,
            color: channel.color.filter(|color| *color <= 0xFF_FF_FF),
            notification_mode: stream_notification(channel.notification_mode).into(),
            topics: channel
                .topics
                .iter()
                .map(|topic| ChatDetailsTopic {
                    id: topic.id.to_string(),
                    title: topic.name.clone(),
                    done: topic.done,
                    notification_mode: topic.notification_mode.into(),
                    unread_count: topic.unread_count,
                })
                .collect(),
            members: channel
                .members
                .iter()
                .map(|member| ChatDetailsMember {
                    user_id: member.user_id.to_string(),
                    display_name: member
                        .profile
                        .as_ref()
                        .map(|profile| profile.display_name.clone()),
                    role: match member.role {
                        StreamRole::Guest => "guest",
                        StreamRole::Member => "member",
                        StreamRole::Moderator => "moderator",
                        StreamRole::Administrator => "administrator",
                        StreamRole::Owner => "owner",
                        StreamRole::Unknown => "unknown",
                    }
                    .into(),
                    is_self: member.is_self,
                })
                .collect(),
        },
    }
}

/// Возвращает стабильное имя серверного режима для локализации.
fn stream_notification(mode: StreamNotificationMode) -> &'static str {
    match mode {
        StreamNotificationMode::AllMessages => "all_messages",
        StreamNotificationMode::MentionsOnly => "mentions_only",
        StreamNotificationMode::Muted => "muted",
    }
}

impl From<TopicNotificationMode> for ChatTopicNotification {
    /// Читает подтверждённый Core режим темы.
    fn from(mode: TopicNotificationMode) -> Self {
        match mode {
            TopicNotificationMode::Default => Self::Default,
            TopicNotificationMode::Mute => Self::Mute,
            TopicNotificationMode::Unmute => Self::Unmute,
            TopicNotificationMode::Follow => Self::Follow,
        }
    }
}

impl From<ChatTopicNotification> for TopicNotificationMode {
    /// Преобразует выбранный режим без передачи свободного текста серверу.
    fn from(mode: ChatTopicNotification) -> Self {
        match mode {
            ChatTopicNotification::Default => Self::Default,
            ChatTopicNotification::Mute => Self::Mute,
            ChatTopicNotification::Unmute => Self::Unmute,
            ChatTopicNotification::Follow => Self::Follow,
        }
    }
}

//! Передаёт iOS личный профиль, статус и аватар через общий источник Workspace.

use uuid::Uuid;
use workspace_core::{
    directory::{AvatarState, AvatarStore, ProfilePresence, UserProfile},
    messenger::{
        details::sidebar_profile_link,
        own_profile::{PersonalEdit, PersonalIdentity, StatusEdit},
    },
};

use crate::{MobileAuth, MobileDirectChatError, OwnerContext};

/// Публичные данные текущего пользователя для шапки и статуса.
#[derive(uniffi::Record)]
pub struct MobileOwnProfile {
    pub display_name: String,                    // Имя из каталога.
    pub email: Option<String>,                   // Адрес из каталога, если доступен.
    pub presence: Option<MobileProfilePresence>, // Подтверждённое присутствие.
    pub status_text: Option<String>,             // Текст пользовательского статуса.
    pub status_emoji: Option<String>,            // Эмодзи пользовательского статуса.
    pub created_at: Option<String>,              // Дата регистрации из каталога.
    pub has_avatar: bool,                        // У пользователя есть ссылка на фото.
    pub share_url: Option<String>,               // Ссылка на карточку в Workspace.
}

/// Состояние присутствия для отображения в iOS.
#[derive(uniffi::Enum)]
pub enum MobileProfilePresence {
    Active,       // Пользователь в сети.
    Idle,         // Пользователь отошёл.
    Offline,      // Пользователь не в сети.
    DoNotDisturb, // Включено «Не беспокоить».
}

/// Поля редактирования собственной записи IAM.
#[derive(uniffi::Record)]
pub struct MobileOwnIdentity {
    pub username: String,            // Имя входа.
    pub first_name: Option<String>,  // Имя.
    pub last_name: Option<String>,   // Фамилия.
    pub email: Option<String>,       // Адрес из IAM.
    pub phone: Option<String>,       // Телефон.
    pub description: Option<String>, // Текст «О себе».
}

impl From<PersonalIdentity> for MobileOwnIdentity {
    /// Переносит подтверждённые поля IAM в iOS.
    fn from(identity: PersonalIdentity) -> Self {
        Self {
            username: identity.username,
            first_name: identity.first_name,
            last_name: identity.last_name,
            email: identity.email,
            phone: identity.phone,
            description: identity.description,
        }
    }
}

impl MobileOwnProfile {
    /// Строит снимок и общую ссылку на карточку текущего пользователя.
    fn from_core(profile: UserProfile, owner: &workspace_core::context::OwnerContext) -> Self {
        Self {
            display_name: profile.display_name,
            email: profile.email,
            presence: profile.presence.map(|presence| match presence {
                ProfilePresence::Active => MobileProfilePresence::Active,
                ProfilePresence::Idle => MobileProfilePresence::Idle,
                ProfilePresence::Offline => MobileProfilePresence::Offline,
                ProfilePresence::DoNotDisturb => MobileProfilePresence::DoNotDisturb,
            }),
            status_text: profile.status_text,
            status_emoji: profile.status_emoji,
            created_at: profile.created_at,
            has_avatar: profile.avatar.is_some(),
            share_url: Uuid::parse_str(&owner.user_id)
                .ok()
                .and_then(|id| sidebar_profile_link(owner, id).ok()),
        }
    }
}

#[uniffi::export]
impl MobileAuth {
    /// Читает публичный профиль выбранного входа.
    pub async fn load_own_profile(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<MobileOwnProfile, MobileDirectChatError> {
        self.run_direct_chat(
            owner,
            generation,
            |services, owner, generation| async move {
                let profile = services
                    .source
                    .own_profile(&services.sync, &owner, generation)
                    .await?;
                Ok(MobileOwnProfile::from_core(profile, &owner))
            },
        )
        .await
    }

    /// Применяет статус и возвращает подтверждённые сервером значения.
    pub async fn set_own_status(
        &self,
        owner: OwnerContext,
        generation: u64,
        text: String,
        emoji: String,
        presence: Option<MobileProfilePresence>,
    ) -> Result<MobileOwnProfile, MobileDirectChatError> {
        self.run_direct_chat(
            owner,
            generation,
            move |services, owner, generation| async move {
                let presence = match presence {
                    Some(MobileProfilePresence::Active) | None => ProfilePresence::Active,
                    Some(MobileProfilePresence::Idle) => ProfilePresence::Idle,
                    Some(MobileProfilePresence::Offline) => ProfilePresence::Offline,
                    Some(MobileProfilePresence::DoNotDisturb) => ProfilePresence::DoNotDisturb,
                };
                let edit = StatusEdit {
                    text: Some(text),
                    emoji: Some(emoji),
                    presence,
                };
                let profile = services
                    .source
                    .edit_own_status(&services.sync, &owner, generation, edit)
                    .await?;
                Ok(MobileOwnProfile::from_core(profile, &owner))
            },
        )
        .await
    }

    /// Меняет только присутствие, сохраняя статус на сервере.
    pub async fn set_own_away(
        &self,
        owner: OwnerContext,
        generation: u64,
        away: bool,
    ) -> Result<MobileOwnProfile, MobileDirectChatError> {
        self.run_direct_chat(
            owner,
            generation,
            move |services, owner, generation| async move {
                let edit = StatusEdit {
                    text: None,
                    emoji: None,
                    presence: if away {
                        ProfilePresence::Idle
                    } else {
                        ProfilePresence::Active
                    },
                };
                let profile = services
                    .source
                    .edit_own_status(&services.sync, &owner, generation, edit)
                    .await?;
                Ok(MobileOwnProfile::from_core(profile, &owner))
            },
        )
        .await
    }

    /// Читает собственные данные для страницы редактирования.
    pub async fn load_own_identity(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<MobileOwnIdentity, MobileDirectChatError> {
        self.run_direct_chat(
            owner,
            generation,
            |services, owner, generation| async move {
                Ok(services
                    .source
                    .own_identity(&services.sync, &owner, generation)
                    .await?
                    .into())
            },
        )
        .await
    }

    /// Рассчитывает изменения относительно снимка, с которым пользователь открыл редактор.
    pub async fn set_own_identity(
        &self,
        owner: OwnerContext,
        generation: u64,
        baseline: MobileOwnIdentity,
        fields: MobileOwnIdentity,
    ) -> Result<MobileOwnIdentity, MobileDirectChatError> {
        self.run_direct_chat(
            owner,
            generation,
            |services, owner, generation| async move {
                let identity = PersonalIdentity {
                    uuid: Uuid::parse_str(&owner.user_id)
                        .map_err(|_| MobileDirectChatError::StaleSession)?,
                    username: baseline.username,
                    first_name: baseline.first_name,
                    last_name: baseline.last_name,
                    email: baseline.email,
                    phone: baseline.phone,
                    description: baseline.description,
                };
                let edit = PersonalEdit::new(
                    &identity,
                    fields.first_name.as_deref().unwrap_or_default(),
                    fields.last_name.as_deref().unwrap_or_default(),
                    fields.phone.as_deref().unwrap_or_default(),
                    fields.description.as_deref().unwrap_or_default(),
                );
                if !edit.is_valid() {
                    return Err(MobileDirectChatError::Rejected);
                }
                if edit.is_empty() {
                    return Ok(identity.into());
                }
                Ok(services
                    .source
                    .edit_own_identity(&services.sync, &owner, generation, edit)
                    .await?
                    .into())
            },
        )
        .await
    }

    /// Загружает фото из общего кэша и каталога, проверяя актуальность входа.
    pub async fn load_own_avatar(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Option<Vec<u8>>, MobileDirectChatError> {
        self.run_direct_chat(
            owner,
            generation,
            |services, owner, generation| async move {
                let user = Uuid::parse_str(&owner.user_id)
                    .map_err(|_| MobileDirectChatError::StaleSession)?;
                // Подписке нужен исполнитель профиля, чтобы общий загрузчик пережил этот запрос.
                let executor = services
                    .read_executor
                    .ok_or(MobileDirectChatError::Unavailable)?;
                let store = AvatarStore::new(services.sync, services.source);
                let mut receiver = {
                    let _guard = executor.enter();
                    store.subscribe(&owner, generation, user)?
                };
                let state = tokio::time::timeout(
                    std::time::Duration::from_secs(30),
                    receiver.wait_for(|state| !matches!(state, AvatarState::Loading)),
                )
                .await
                .map_err(|_| MobileDirectChatError::Unavailable)?
                .map_err(|_| MobileDirectChatError::Unavailable)?;
                match &*state {
                    AvatarState::Ready(image) => Ok(Some(image.bytes.clone())),
                    AvatarState::Missing => Ok(None),
                    AvatarState::SessionEnded => Err(MobileDirectChatError::StaleSession),
                    _ => Err(MobileDirectChatError::Unavailable),
                }
            },
        )
        .await
    }

    /// Загружает выбранное фото или сбрасывает его по запросу пользователя.
    pub async fn set_own_avatar(
        &self,
        owner: OwnerContext,
        generation: u64,
        photo: Option<Vec<u8>>,
    ) -> Result<MobileOwnProfile, MobileDirectChatError> {
        self.run_direct_chat(
            owner,
            generation,
            |services, owner, generation| async move {
                let profile = services
                    .source
                    .edit_own_avatar(&services.sync, &owner, generation, photo)
                    .await?;
                Ok(MobileOwnProfile::from_core(profile, &owner))
            },
        )
        .await
    }
}

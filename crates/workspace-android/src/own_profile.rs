//! Передаёт Kotlin имя, контакты, присутствие и статус текущего входа.

use std::time::Duration;

use uuid::Uuid;
use workspace_core::{
    context::SessionGeneration,
    directory::{AvatarState, AvatarStore, ProfilePresence, UserProfile},
    messenger::{
        details::DetailsError,
        own_profile::{
            OwnProfileUpdate, PersonalEdit, PersonalIdentity, StatusEdit, own_avatar_format,
        },
    },
    runtime::SourceError,
};

use crate::{
    profile::WorkspaceProfile,
    sections::{SectionReadError, SectionWriteError},
    session::OwnerContext,
};

/// Состояние присутствия текущего пользователя, если сервер его вернул.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum OwnProfilePresence {
    Active,       // Пользователь в сети.
    Idle,         // Пользователь отошёл.
    Offline,      // Пользователь не в сети.
    DoNotDisturb, // Включено «Не беспокоить».
}

impl From<ProfilePresence> for OwnProfilePresence {
    /// Использует одинаковые значения присутствия в своём профиле и карточке собеседника.
    fn from(presence: ProfilePresence) -> Self {
        match presence {
            ProfilePresence::Active => Self::Active,
            ProfilePresence::Idle => Self::Idle,
            ProfilePresence::Offline => Self::Offline,
            ProfilePresence::DoNotDisturb => Self::DoNotDisturb,
        }
    }
}

/// Данные текущего входа для профиля и переключателя организаций.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct OwnProfileDetails {
    pub display_name: String,                 // Имя из справочника или IAM.
    pub email: Option<String>,                // Адрес из справочника или IAM.
    pub status_text: Option<String>,          // Пользовательский текст статуса.
    pub status_emoji: Option<String>,         // Эмодзи статуса.
    pub presence: Option<OwnProfilePresence>, // Подтверждённое присутствие.
}

/// Данные IAM, которые редактор открывает и возвращает вместе с исходным снимком.
#[derive(Clone, Debug, Eq, PartialEq, uniffi::Record)]
pub struct OwnIdentity {
    pub username: String, // Подтверждённое имя входа, доступное только для чтения.
    pub first_name: Option<String>, // Имя владельца.
    pub last_name: Option<String>, // Фамилия владельца.
    pub email: Option<String>, // Подтверждённый адрес, доступный только для чтения.
    pub phone: Option<String>, // Контактный номер, если он сохранён.
    pub description: Option<String>, // Текст «О себе».
}

/// Проверяет фактический формат и допустимый размер фото до показа подтверждения.
#[uniffi::export]
pub fn validate_own_avatar_photo(photo: Vec<u8>) -> Result<(), SectionWriteError> {
    own_avatar_format(&photo)
        .map(|_| ())
        .ok_or(SectionWriteError::InvalidInput)
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Читает проверенное изображение из общего кэша текущего пользователя.
    pub async fn load_own_avatar(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Option<Vec<u8>>, SectionReadError> {
        self.read_own_avatar(owner, generation, false).await
    }

    /// Подтверждает актуальное фото принудительным GET без повторной записи.
    pub async fn refresh_own_avatar(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Option<Vec<u8>>, SectionReadError> {
        self.read_own_avatar(owner, generation, true).await
    }
}

impl WorkspaceProfile {
    /// Читает изображение того же владельца через общий кэш или строгую серверную сверку.
    async fn read_own_avatar(
        &self,
        owner: OwnerContext,
        generation: u64,
        reconcile: bool,
    ) -> Result<Option<Vec<u8>>, SectionReadError> {
        let services = self.services()?;
        let user = Uuid::parse_str(&owner.user_id)
            .ok()
            .filter(|id| !id.is_nil())
            .ok_or(SectionReadError::StaleSession)?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let store = AvatarStore::new(services.sync.clone(), services.source.clone());
        let state = tokio::time::timeout(Duration::from_secs(30), async {
            if reconcile {
                store.reconcile(&owner, generation, user).await
            } else {
                store.load_refreshed(&owner, generation, user).await
            }
        })
        .await
        .map_err(|_| SectionReadError::Unavailable)??;
        self.services()?;
        services
            .auth
            .with_confirmed_generation(&owner, generation, || match state {
                AvatarState::Ready(image) => Ok(Some(image.bytes.clone())),
                AvatarState::Missing => Ok(None),
                AvatarState::SessionEnded => Err(SectionReadError::StaleSession),
                AvatarState::Failed | AvatarState::Loading => Err(SectionReadError::Unavailable),
            })?
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Устанавливает выбранное фото владельца или возвращает системный аватар при None.
    pub async fn update_own_avatar(
        &self,
        owner: OwnerContext,
        generation: u64,
        photo: Option<Vec<u8>>,
    ) -> Result<OwnProfileDetails, SectionWriteError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let result = services
            .source
            .edit_own_avatar(&services.sync, &owner, generation, photo)
            .await?;
        self.services()?;
        Ok(services
            .auth
            .with_confirmed_generation(&owner, generation, || result.into())?)
    }

    /// Читает данные профиля через общий справочник с дополнением из IAM.
    pub async fn load_own_profile(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<OwnProfileDetails, SectionReadError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let mut profile = None::<UserProfile>;
        let result = services
            .source
            .read_own_profile_updates(&services.sync, &owner, generation, |update| match update {
                OwnProfileUpdate::Profile(value) => profile = Some(value),
                OwnProfileUpdate::Email(value) => {
                    if let Some(profile) = profile.as_mut() {
                        profile.email = Some(value);
                    }
                }
            })
            .await;
        self.services()?;
        services
            .auth
            .with_confirmed_generation(&owner, generation, || ())?;
        match profile {
            Some(profile) => Ok(profile.into()),
            None => Err(result
                .err()
                .map(Into::into)
                .unwrap_or(SectionReadError::NotFound)),
        }
    }

    /// Читает подтверждённую карточку IAM текущего владельца.
    pub async fn load_own_identity(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<OwnIdentity, SectionReadError> {
        let services = self.services()?;
        let identity = services
            .source
            .own_identity(&services.sync, &owner.into(), SessionGeneration(generation))
            .await?;
        self.services()?;
        Ok(identity.into())
    }

    /// Сохраняет изменённые поля IAM по сравнению с открытым снимком.
    pub async fn update_own_identity(
        &self,
        owner: OwnerContext,
        generation: u64,
        baseline: OwnIdentity,
        fields: OwnIdentity,
    ) -> Result<OwnIdentity, SectionWriteError> {
        let services = self.services()?;
        let owner: workspace_core::context::OwnerContext = owner.into();
        let generation = SessionGeneration(generation);
        let uuid = Uuid::parse_str(&owner.user_id).map_err(|_| SectionWriteError::StaleSession)?;
        let baseline = PersonalIdentity {
            uuid,
            username: baseline.username,
            first_name: baseline.first_name,
            last_name: baseline.last_name,
            email: baseline.email,
            phone: baseline.phone,
            description: baseline.description,
        };
        let edit = PersonalEdit::new(
            &baseline,
            fields.first_name.as_deref().unwrap_or_default(),
            fields.last_name.as_deref().unwrap_or_default(),
            fields.phone.as_deref().unwrap_or_default(),
            fields.description.as_deref().unwrap_or_default(),
        );
        if !edit.is_valid() {
            return Err(SectionWriteError::InvalidInput);
        }
        let identity = if edit.is_empty() {
            services
                .source
                .own_identity(&services.sync, &owner, generation)
                .await?
        } else {
            services
                .source
                .edit_own_identity(&services.sync, &owner, generation, edit)
                .await?
        };
        self.services()?;
        Ok(identity.into())
    }

    /// Сохраняет текст и эмодзи статуса, предварительно сверив присутствие через Core.
    pub async fn update_own_status(
        &self,
        owner: OwnerContext,
        generation: u64,
        text: String,
        emoji: String,
    ) -> Result<OwnProfileDetails, SectionWriteError> {
        let services = self.services()?;
        let profile = services
            .source
            .edit_own_status_text(
                &services.sync,
                &owner.into(),
                SessionGeneration(generation),
                text,
                emoji,
            )
            .await?;
        self.services()?;
        Ok(profile.into())
    }

    /// Переключает присутствие, сохраняя текст и эмодзи статуса.
    pub async fn set_own_away(
        &self,
        owner: OwnerContext,
        generation: u64,
        away: bool,
    ) -> Result<OwnProfileDetails, SectionWriteError> {
        let services = self.services()?;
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
            .edit_own_status(
                &services.sync,
                &owner.into(),
                SessionGeneration(generation),
                edit,
            )
            .await?;
        self.services()?;
        Ok(profile.into())
    }
}

impl From<PersonalIdentity> for OwnIdentity {
    /// Переносит проверенные поля ответа IAM в редактор.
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

impl From<UserProfile> for OwnProfileDetails {
    /// Передаёт поля профиля и общего статуса, которыми может пользоваться Android.
    fn from(profile: UserProfile) -> Self {
        Self {
            display_name: profile.display_name,
            email: profile.email,
            status_text: profile.status_text,
            status_emoji: profile.status_emoji,
            presence: profile.presence.map(Into::into),
        }
    }
}

impl From<DetailsError> for SectionReadError {
    /// Различает недоступный вход, запрет сервера и отсутствие карточки.
    fn from(error: DetailsError) -> Self {
        match error {
            DetailsError::Auth(error) => error.into(),
            DetailsError::AccessLost
            | DetailsError::ActionDenied
            | DetailsError::Source(SourceError::Unauthorized | SourceError::Forbidden) => {
                Self::Denied
            }
            DetailsError::ProfileUnavailable => Self::NotFound,
            _ => Self::Unavailable,
        }
    }
}

impl From<DetailsError> for SectionWriteError {
    /// Передаёт отказ или временную ошибку источника без данных сетевого ответа.
    fn from(error: DetailsError) -> Self {
        match error {
            DetailsError::InvalidAvatar => Self::InvalidInput,
            DetailsError::UnknownWrite => Self::UnknownOutcome,
            other => SectionReadError::from(other).into(),
        }
    }
}

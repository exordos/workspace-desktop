//! Передаёт SwiftUI проверенные карточки профиля и редактируемые поля текущего входа.

use uuid::Uuid;
use workspace_core::{
    directory::{ProfilePresence, UserProfile},
    messenger::own_profile::{PersonalEdit, PersonalIdentity},
};

use crate::{MobileAuth, OwnerContext, direct_chat::MobileDirectChatError};

/// Публичные поля карточки, доступные в текущем проекте.
#[derive(uniffi::Record)]
pub struct MobileContactProfile {
    pub id: String,                 // UUID сотрудника для подписи и аватара.
    pub name: String,               // Имя из каталога.
    pub email: Option<String>,      // Адрес из каталога, если он доступен.
    pub status: Option<String>,     // Эмодзи и текст ручного статуса.
    pub online: bool,               // Справочник подтвердил активное присутствие.
    pub created_at: Option<String>, // Время создания записи, если оно доступно.
}

/// Личные поля, которые текущий пользователь может сохранить в IAM.
#[derive(Clone, uniffi::Record)]
pub struct MobilePersonalProfile {
    pub first_name: String,  // Имя для поля ввода.
    pub last_name: String,   // Фамилия для поля ввода.
    pub phone: String,       // Контактный номер.
    pub description: String, // Текст «О себе».
}

impl From<PersonalIdentity> for MobilePersonalProfile {
    /// Подготавливает поля IAM для формы профиля.
    fn from(identity: PersonalIdentity) -> Self {
        Self {
            first_name: identity.first_name.unwrap_or_default(),
            last_name: identity.last_name.unwrap_or_default(),
            phone: identity.phone.unwrap_or_default(),
            description: identity.description.unwrap_or_default(),
        }
    }
}

/// Отбирает публичные данные из ответа Core и связывает их с проверенным UUID.
fn contact(id: String, profile: UserProfile) -> MobileContactProfile {
    let status = profile.status_label();
    MobileContactProfile {
        id,
        name: profile.display_name,
        email: profile.email,
        status,
        online: profile.presence == Some(ProfilePresence::Active),
        created_at: profile.created_at,
    }
}

#[uniffi::export]
impl MobileAuth {
    /// Читает карточку собеседника указанной подтверждённой лички.
    pub async fn mobile_contact_profile(
        &self,
        owner: OwnerContext,
        generation: u64,
        stream_id: String,
    ) -> Result<MobileContactProfile, MobileDirectChatError> {
        let stream = Uuid::parse_str(&stream_id).map_err(|_| MobileDirectChatError::Rejected)?;
        self.run_direct_chat(
            owner,
            generation,
            move |services, owner, generation| async move {
                let result = services
                    .source
                    .sidebar_contact(&services.sync, &owner, generation, stream)
                    .await?;
                Ok(contact(result.user_id.to_string(), result.profile))
            },
        )
        .await
    }

    /// Читает публичную карточку текущего пользователя.
    pub async fn mobile_own_profile(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<MobileContactProfile, MobileDirectChatError> {
        self.run_direct_chat(
            owner,
            generation,
            |services, owner, generation| async move {
                let profile = services
                    .source
                    .own_profile(&services.sync, &owner, generation)
                    .await?;
                Ok(contact(owner.user_id, profile))
            },
        )
        .await
    }

    /// Читает личные поля владельца сессии из IAM.
    pub async fn mobile_personal_profile(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<MobilePersonalProfile, MobileDirectChatError> {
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

    /// Сохраняет введённые поля, если они изменились со времени открытия формы.
    pub async fn save_mobile_personal_profile(
        &self,
        owner: OwnerContext,
        generation: u64,
        baseline: MobilePersonalProfile,
        fields: MobilePersonalProfile,
    ) -> Result<MobilePersonalProfile, MobileDirectChatError> {
        self.run_direct_chat(
            owner,
            generation,
            move |services, owner, generation| async move {
                let identity = services
                    .source
                    .own_identity(&services.sync, &owner, generation)
                    .await?;
                let edit = PersonalEdit::new(
                    &PersonalIdentity {
                        first_name: Some(baseline.first_name),
                        last_name: Some(baseline.last_name),
                        phone: Some(baseline.phone),
                        description: Some(baseline.description),
                        ..identity.clone()
                    },
                    &fields.first_name,
                    &fields.last_name,
                    &fields.phone,
                    &fields.description,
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
}

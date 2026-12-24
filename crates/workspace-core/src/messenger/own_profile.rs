//! Читает личную информацию и сохраняет статус и профиль текущего входа.
//! Все вызовы проверяют поколение сессии до отправки и после ответа.

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    auth::Service,
    context::{OwnerContext, SessionGeneration},
    directory::{AvatarFormat, ProfilePresence, UserProfile},
    runtime::SourceError,
    sync::Sync,
};

use super::{MessengerSource, details::DetailsError};

/// Данные личной карточки из IAM. UUID должен совпадать с владельцем сессии.
#[derive(Clone, Debug, Deserialize)]
pub struct PersonalIdentity {
    pub uuid: Uuid,                  // Идентификатор записи IAM.
    pub username: String,            // Логин пользователя.
    pub first_name: Option<String>,  // Имя.
    pub last_name: Option<String>,   // Фамилия.
    pub email: Option<String>,       // Адрес из IAM.
    pub phone: Option<String>,       // Контактный номер, если сохранён.
    pub description: Option<String>, // Текст «О себе».
}

impl PersonalIdentity {
    /// Возвращает почту из IAM, если в ней есть текст.
    fn display_email(&self) -> Option<String> {
        self.email
            .as_deref()
            .map(str::trim)
            .filter(|email| !email.is_empty())
            .map(str::to_owned)
    }

    /// Собирает подпись из IAM, если справочник Workspace не вернул профиль.
    fn into_profile_summary(self) -> UserProfile {
        let name = [self.first_name.as_deref(), self.last_name.as_deref()]
            .into_iter()
            .flatten()
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(" ");
        UserProfile {
            display_name: if name.is_empty() {
                self.username.trim().to_owned()
            } else {
                name
            },
            email: self.display_email(),
            presence: None,
            status_text: None,
            status_emoji: None,
            avatar: None,
            created_at: None,
        }
    }
}

/// Профиль, доступный сейчас, и дополнение к нему после чтения IAM.
pub enum OwnProfileUpdate {
    Profile(UserProfile), // Готовые данные справочника или резервный профиль целиком из IAM.
    Email(String),        // Почта из IAM для уже показанного профиля справочника.
}

/// Максимальный размер файла из настроек Workspace.
pub const MAX_OWN_AVATAR_BYTES: usize = 25 * 1024 * 1024;

/// Проверяет лимит и сигнатуру собственного аватара до подтверждения и отправки.
pub fn own_avatar_format(photo: &[u8]) -> Option<AvatarFormat> {
    (photo.len() <= MAX_OWN_AVATAR_BYTES)
        .then(|| AvatarFormat::sniff(photo))
        .flatten()
}

/// Изменившиеся поля карточки. Вложенное None очищает имя через JSON null.
#[derive(Serialize)]
pub struct PersonalEdit {
    #[serde(skip_serializing_if = "Option::is_none")]
    first_name: Option<Option<String>>, // None пропускает неизменённое имя.
    #[serde(skip_serializing_if = "Option::is_none")]
    last_name: Option<Option<String>>, // None пропускает неизменённую фамилию.
    #[serde(skip_serializing_if = "Option::is_none")]
    phone: Option<String>, // Номер или пустая строка для удаления.
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>, // Новый текст «О себе».
}

impl PersonalEdit {
    /// Вычисляет изменения относительно последнего подтверждённого ответа IAM.
    pub fn new(
        baseline: &PersonalIdentity,
        first: &str,
        last: &str,
        phone: &str,
        description: &str,
    ) -> Self {
        let first = first.trim();
        let last = last.trim();
        let phone = phone.trim();
        let name_patch = |before: Option<&str>, after: &str| {
            (before.unwrap_or_default() != after)
                .then(|| (!after.is_empty()).then(|| after.to_owned()))
        };
        Self {
            first_name: name_patch(baseline.first_name.as_deref(), first),
            last_name: name_patch(baseline.last_name.as_deref(), last),
            phone: (baseline.phone.as_deref().unwrap_or_default() != phone)
                .then(|| phone.to_owned()),
            description: (baseline.description.as_deref().unwrap_or_default() != description)
                .then(|| description.to_owned()),
        }
    }

    /// Допускает пустое имя, учитывает длину Unicode и ограничение номера.
    pub fn is_valid(&self) -> bool {
        [&self.first_name, &self.last_name]
            .into_iter()
            .filter_map(|field| field.as_ref()?.as_deref())
            .all(|part| part.chars().count() <= 128 && !part.contains('\n'))
            && self
                .phone
                .as_deref()
                .is_none_or(|phone| phone.chars().count() <= 15)
    }

    /// Сообщает странице, что IAM-запрос не нужен.
    pub fn is_empty(&self) -> bool {
        self.first_name.is_none()
            && self.last_name.is_none()
            && self.phone.is_none()
            && self.description.is_none()
    }
}

/// Изменение присутствия и, при необходимости, пользовательского статуса.
pub struct StatusEdit {
    pub text: Option<String>, // None сохраняет текст на сервере; пустая строка очищает его.
    pub emoji: Option<String>, // None сохраняет эмодзи на сервере; пустая строка очищает его.
    pub presence: ProfilePresence, // Присутствие, которое требует сервер.
}

impl MessengerSource {
    /// Читает публичную часть личного профиля без зависимости от открытого разговора.
    pub async fn own_profile(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<UserProfile, DetailsError> {
        let user = owner_uuid(owner)?;
        let token = sync
            .auth()
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let result = self.rest.sidebar_profile(owner, &token, user).await;
        sync.auth()
            .with_active_generation(owner, generation, || ())?;
        result?.ok_or(DetailsError::ProfileUnavailable)
    }

    /// Сразу передаёт профиль справочника и при необходимости дочитывает данные IAM.
    /// Если дополнительный запрос завершился ошибкой, уже переданный профиль остаётся доступен.
    pub async fn read_own_profile_updates(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        mut publish: impl FnMut(OwnProfileUpdate),
    ) -> Result<(), DetailsError> {
        match self.own_profile(sync, owner, generation).await {
            Ok(profile) => {
                let needs_email = profile.email.is_none();
                publish(OwnProfileUpdate::Profile(profile));
                if needs_email {
                    let identity = self.own_identity(sync, owner, generation).await?;
                    if let Some(email) = identity.display_email() {
                        publish(OwnProfileUpdate::Email(email));
                    }
                }
            }
            Err(error @ DetailsError::Auth(_)) => return Err(error),
            Err(error) => {
                let identity = self
                    .own_identity(sync, owner, generation)
                    .await
                    .map_err(|_| error)?;
                publish(OwnProfileUpdate::Profile(identity.into_profile_summary()));
            }
        }
        Ok(())
    }

    /// Загружает редактируемые поля из IAM и проверяет владельца ответа.
    pub async fn own_identity(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<PersonalIdentity, DetailsError> {
        let user = owner_uuid(owner)?;
        let token = sync
            .auth()
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let result = self.rest.own_identity(owner, &token, user, None).await;
        sync.auth()
            .with_active_generation(owner, generation, || ())?;
        Ok(result?)
    }

    /// Сохраняет личные данные в IAM. Некорректный ввод не отправляется.
    pub async fn edit_own_identity(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        edit: PersonalEdit,
    ) -> Result<PersonalIdentity, DetailsError> {
        let user = owner_uuid(owner)?;
        if !edit.is_valid() || edit.is_empty() {
            return Err(SourceError::InvalidResponse.into());
        }
        let token = sync
            .auth()
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let result = self
            .rest
            .own_identity(owner, &token, user, Some(&edit))
            .await;
        sync.auth()
            .with_active_generation(owner, generation, || ())?;
        Ok(result?)
    }

    /// Перед записью текста читает актуальное присутствие, чтобы не вернуть старое значение.
    pub async fn edit_own_status_text(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        text: String,
        emoji: String,
    ) -> Result<UserProfile, DetailsError> {
        let profile = self.own_profile(sync, owner, generation).await?;
        let presence = profile.presence.ok_or(DetailsError::ProfileUnavailable)?;
        // Сервер требует присутствие в запросе. Между чтением и записью оно всё ещё может измениться.
        self.edit_own_status(
            sync,
            owner,
            generation,
            StatusEdit {
                text: Some(text),
                emoji: Some(emoji),
                presence,
            },
        )
        .await
    }

    /// Обновляет текущий пользовательский статус через действие присутствия.
    pub async fn edit_own_status(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        edit: StatusEdit,
    ) -> Result<UserProfile, DetailsError> {
        let user = owner_uuid(owner)?;
        let token = sync
            .auth()
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let result = self.rest.edit_own_status(owner, &token, user, edit).await;
        sync.auth()
            .with_active_generation(owner, generation, || ())?;
        Ok(result?)
    }

    /// Меняет аватар файлом или возвращает его системную заглушку, сохраняя владельца.
    pub async fn edit_own_avatar(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        file: Option<Vec<u8>>,
    ) -> Result<UserProfile, DetailsError> {
        if file
            .as_deref()
            .is_some_and(|photo| own_avatar_format(photo).is_none())
        {
            return Err(DetailsError::InvalidAvatar);
        }
        let user = owner_uuid(owner)?;
        let token = sync
            .auth()
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let fence = sync
            .auth()
            .with_active_generation(owner, generation, || {
                // Если экран прекратит ждать POST, следующее чтение всё равно сверит фото с сервером.
                sync.storage().require_avatar_check(owner, user)
            })?
            .map_err(|_| SourceError::Temporary)?;
        let result = self.rest.edit_own_avatar(owner, &token, user, file).await;
        sync.auth().with_active_generation(owner, generation, || {
            if let Ok(profile) = &result {
                let reference = profile
                    .avatar
                    .as_deref()
                    .and_then(crate::directory::normalize_avatar_reference);
                match sync
                    .storage()
                    .save_avatar_edit(owner, user, fence, reference.as_deref())
                {
                    Ok(true) => sync.publish_avatar_change(owner, generation, user),
                    Ok(false) => {}
                    Err(error) => log::warn!(
                        "event=workspace_avatar_cache_update result=failed error={error}"
                    ),
                }
            } else if matches!(result, Err(DetailsError::UnknownWrite)) {
                match sync.storage().require_avatar_check(owner, user) {
                    Ok(_) => sync.publish_avatar_change(owner, generation, user),
                    Err(error) => log::warn!(
                        "event=workspace_avatar_cache_recheck result=failed error={error}"
                    ),
                }
            }
        })?;
        result
    }
}

/// Не отправляет запрос личного профиля с идентификатором из неполной сессии.
fn owner_uuid(owner: &OwnerContext) -> Result<Uuid, SourceError> {
    Uuid::parse_str(&owner.user_id)
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or(SourceError::InvalidResponse)
}

/// Строит ссылку на избранное в веб-клиенте текущей организации без токенов.
pub fn favorites_link(owner: &OwnerContext) -> Result<String, SourceError> {
    let mut url = super::rest::workspace_origin(owner)?;
    url.path_segments_mut()
        .map_err(|_| SourceError::InvalidResponse)?
        .clear()
        .extend([
            "org",
            owner.organization_id.as_str(),
            "project",
            owner.project_id.as_str(),
            "activity",
            "favorites",
        ]);
    Ok(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Имя можно очистить, неизменённые поля при этом не отправляются.
    #[test]
    fn patch_only_sends_changed_fields_and_supports_null_names() {
        let identity = PersonalIdentity {
            uuid: Uuid::from_u128(1),
            username: "local".into(),
            first_name: Some("Имя".into()),
            last_name: None,
            email: None,
            phone: Some("123".into()),
            description: None,
        };
        let clean = PersonalEdit::new(&identity, " ", " ", " 123 ", "Строка 1\nСтрока 2");
        assert!(clean.is_valid());
        assert_eq!(
            serde_json::to_value(clean).unwrap(),
            serde_json::json!({"first_name":null,"description":"Строка 1\nСтрока 2"})
        );
        assert!(!PersonalEdit::new(&identity, "Имя\nФамилия", "", "123", "").is_valid());
        assert!(PersonalEdit::new(&identity, "Имя", "", "123", "").is_empty());
    }
}

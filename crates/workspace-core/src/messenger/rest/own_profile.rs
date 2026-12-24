//! Вызывает IAM для данных профиля и Workspace для статуса и аватара.

use reqwest::{Method, header::CONTENT_TYPE};

use super::*;
use crate::{
    directory::{AvatarFormat, ProfilePresence, ProfileRow, UserProfile},
    messenger::{
        details::DetailsError,
        own_profile::{PersonalEdit, PersonalIdentity, StatusEdit, own_avatar_format},
    },
};

impl RestClient {
    /// Сверяет UUID IAM и применяет только поля, которые передала страница.
    pub(in crate::messenger) async fn own_identity(
        &self,
        owner: &OwnerContext,
        token: &str,
        user: Uuid,
        edit: Option<&PersonalEdit>,
    ) -> Result<PersonalIdentity, SourceError> {
        let path = format!("/api/core/v1/iam/users/{user}");
        let request = match edit {
            Some(edit) => self
                .profile_mutation(owner, token, Method::PUT, &path)?
                .json(edit),
            None => self.request(owner, token, &path)?,
        };
        let identity: PersonalIdentity = self.profile_json(request).await?;
        if identity.uuid == user && !identity.username.trim().is_empty() {
            Ok(identity)
        } else {
            Err(SourceError::InvalidResponse)
        }
    }

    /// Ограничивает текст и эмодзи перед отправкой, пустые поля обнуляет.
    pub(in crate::messenger) async fn edit_own_status(
        &self,
        owner: &OwnerContext,
        token: &str,
        user: Uuid,
        edit: StatusEdit,
    ) -> Result<UserProfile, SourceError> {
        let path = format!("/api/workspace/v1/users/{user}/actions/presence/invoke");
        let body = status_body(edit);
        let request = self
            .profile_mutation(owner, token, Method::POST, &path)?
            .json(&body);
        self.profile_json::<ProfileRow>(request)
            .await?
            .into_profile(user)
            .ok_or(SourceError::InvalidResponse)
    }

    /// Передаёт поддерживаемое фото или сброс и отделяет неизвестный итог после отправки.
    pub(in crate::messenger) async fn edit_own_avatar(
        &self,
        owner: &OwnerContext,
        token: &str,
        user: Uuid,
        bytes: Option<Vec<u8>>,
    ) -> Result<UserProfile, DetailsError> {
        let uploading = bytes.is_some();
        let request = if let Some(bytes) = bytes {
            let (mime, extension) =
                match own_avatar_format(&bytes).ok_or(DetailsError::InvalidAvatar)? {
                    AvatarFormat::Png => ("image/png", "png"),
                    AvatarFormat::Jpeg => ("image/jpeg", "jpg"),
                    AvatarFormat::Gif => ("image/gif", "gif"),
                    AvatarFormat::Webp => ("image/webp", "webp"),
                };
            // Случайная граница не совпадёт с содержимым, имя файла не берём из внешнего ввода.
            let boundary = format!("workspace-avatar-{}", Uuid::new_v4());
            let mut body = format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"avatar.{extension}\"\r\nContent-Type: {mime}\r\n\r\n").into_bytes();
            body.extend(bytes);
            body.extend(format!("\r\n--{boundary}--\r\n").bytes());
            self.profile_mutation(
                owner,
                token,
                Method::POST,
                &format!("/api/workspace/v1/users/{user}/actions/avatar_upload/invoke"),
            )?
            .header(
                CONTENT_TYPE,
                format!("multipart/form-data; boundary={boundary}"),
            )
            .body(body)
        } else {
            self.profile_mutation(
                owner,
                token,
                Method::POST,
                &format!("/api/workspace/v1/users/{user}/actions/avatar_reset/invoke"),
            )?
            .json(&serde_json::json!({}))
        };
        let response = request.send().await.map_err(|error| {
            let builder_error = error.is_builder();
            let source = request_error(error);
            if builder_error {
                source.into()
            } else {
                DetailsError::UnknownWrite
            }
        })?;
        let status = response.status();
        if status.is_server_error() || status == StatusCode::REQUEST_TIMEOUT {
            return Err(DetailsError::UnknownWrite);
        }
        if !status.is_success() {
            return Err(check_status(status)
                .expect_err("avatar POST was rejected")
                .into());
        }
        let row: serde_json::Value = response
            .json()
            .await
            .map_err(|_| DetailsError::UnknownWrite)?;
        if !row.get("avatar").is_some_and(|avatar| {
            if uploading {
                avatar
                    .as_str()
                    .and_then(crate::directory::avatar_file_id)
                    .is_some()
            } else {
                avatar.is_null()
                    || avatar.as_str().is_some_and(|reference| {
                        crate::directory::avatar_file_id(reference).is_none()
                            && crate::directory::normalize_avatar_reference(reference).is_some()
                    })
            }
        }) {
            return Err(DetailsError::UnknownWrite);
        }
        serde_json::from_value::<ProfileRow>(row)
            .ok()
            .and_then(|row| row.into_profile(user))
            .ok_or(DetailsError::UnknownWrite)
    }

    /// Отправляет изменение на исходный сервер без автоматического повтора.
    fn profile_mutation(
        &self,
        owner: &OwnerContext,
        token: &str,
        method: Method,
        path: &str,
    ) -> Result<RequestBuilder, SourceError> {
        let mut url = workspace_origin(owner)?;
        url.set_path(path);
        Ok(self
            .send
            .request(method, url)
            .header(ACCEPT, "application/json")
            .bearer_auth(token))
    }

    /// Не пытается разбирать тело ошибки как данные пользователя.
    async fn profile_json<T: DeserializeOwned>(
        &self,
        request: RequestBuilder,
    ) -> Result<T, SourceError> {
        let response = request.send().await.map_err(request_error)?;
        check_status(response.status())?;
        response.json().await.map_err(request_error)
    }
}

/// Сохраняет границу UTF-16, которую использует оригинальный интерфейс.
fn nonempty(value: &str, limit: usize) -> Option<String> {
    let value = value.trim();
    let mut remaining = limit;
    let result: String = value
        .chars()
        .take_while(|character| {
            if let Some(left) = remaining.checked_sub(character.len_utf16()) {
                remaining = left;
                true
            } else {
                false
            }
        })
        .collect();
    (!result.is_empty()).then_some(result)
}

/// Строит запрос присутствия, пропуская поля, которые пользователь не менял.
fn status_body(edit: StatusEdit) -> serde_json::Value {
    let status = match edit.presence {
        ProfilePresence::Active => "active",
        ProfilePresence::Idle => "idle",
        ProfilePresence::Offline => "offline",
        ProfilePresence::DoNotDisturb => "do_not_disturb",
    };
    let mut body = serde_json::json!({ "status": status });
    if let Some(text) = edit.text {
        body["text"] = serde_json::json!(nonempty(&text, 256));
    }
    if let Some(emoji) = edit.emoji {
        body["emoji"] = serde_json::json!(nonempty(&emoji, 64));
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Переключение присутствия не перезаписывает статус другого клиента.
    #[test]
    fn presence_only_omits_status_fields() {
        let body = status_body(StatusEdit {
            text: None,
            emoji: None,
            presence: ProfilePresence::Idle,
        });
        assert_eq!(body, serde_json::json!({ "status": "idle" }));
    }

    /// Очистка передаёт null и сохраняет выбранное присутствие.
    #[test]
    fn status_clear_preserves_presence() {
        let body = status_body(StatusEdit {
            text: Some(String::new()),
            emoji: Some(String::new()),
            presence: ProfilePresence::DoNotDisturb,
        });
        assert_eq!(
            body,
            serde_json::json!({ "status": "do_not_disturb", "text": null, "emoji": null })
        );
    }
}

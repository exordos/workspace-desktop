//! Читает безопасный снимок внешних аккаунтов из Workspace.
//! Сначала объявлены команды подключения и публичные данные, затем загрузка и проверка страницы.

mod commands;

pub use commands::{ConnectZulip, ZulipConnectError, ZulipConnectReceipt, ZulipConnectState};

use std::{
    collections::HashMap,
    sync::{Arc, Mutex, Weak},
};

use reqwest::Url;
use serde::Deserialize;
use thiserror::Error;
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;

use crate::{
    auth::{AuthError, Service},
    context::{OwnerContext, SessionGeneration},
    runtime::SourceError,
};

use super::MessengerSource;

const PATH: &str = "/api/workspace/v1/messenger/external_accounts/";
const PAGE_LIMIT: usize = 50;
const MAX_BYTES: usize = 256 * 1024;

/// Безопасное состояние внешнего подключения, известное публичному API Workspace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExternalAccountStatus {
    New,     // Сервер принял запись подключения, синхронизация ещё не началась.
    Syncing, // Сервер синхронизирует данные провайдера.
    Active,  // Сервер подтвердил действующее подключение.
    Error,   // Сервер сообщил об ошибке подключения.
}

/// Публичные сведения о подключении; секреты и произвольный текст сервера сюда не попадают.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ExternalAccount {
    pub id: Uuid,                      // UUID подключения в Workspace.
    pub provider: String,              // Ключ поддержанного провайдера.
    pub status: ExternalAccountStatus, // Состояние из публичного контракта.
    pub disabled: bool,                // Признак остановленного сервером подключения.
    pub origin: Option<String>,        // Только схема и host HTTPS-адреса провайдера.
    pub label: Option<String>,         // Короткое безопасное имя из публичных настроек.
}

/// Одна ограниченная страница внешних подключений.
#[derive(Clone, Eq, PartialEq)]
pub struct ExternalAccountsPage {
    pub accounts: Vec<ExternalAccount>, // Проверенные записи текущего владельца.
    pub next_page_marker: Option<Uuid>, // Маркер для следующего запроса, если сервер его прислал.
    pub owner: OwnerContext, // Владелец снимка, чтобы отбросить результат после смены входа.
    pub generation: SessionGeneration, // Поколение сессии, для которого загружена страница.
}

/// Причина, по которой страницу внешних подключений нельзя использовать.
#[derive(Debug, Error)]
pub enum ExternalAccountsError {
    #[error(transparent)]
    Auth(#[from] AuthError), // Не удалось получить токен текущего поколения.
    #[error("external accounts endpoint is not supported")]
    Unsupported, // Сервер не предоставляет этот маршрут.
    #[error(transparent)]
    Source(#[from] SourceError), // Сетевая ошибка, отказ в доступе или некорректный ответ.
    #[error("external accounts request returned HTTP {0}")]
    Status(u16), // Сервер вернул иной отказ.
}

/// Минимальная форма строки API, из которой пропускаются закрытые поля.
#[derive(Deserialize)]
struct WireAccount {
    uuid: Uuid,                      // Идентификатор подключения.
    provider: String,                // Код провайдера для фильтра.
    provider_uuid: Option<Uuid>,     // Идентификатор провайдера для ограниченной сверки.
    status: String,                  // Публичное состояние подключения.
    project_id: String,              // Проект-владелец записи.
    owner_user_uuid: Option<String>, // Если сервер прислал, дополнительная проверка пользователя.
    disabled: bool,                  // Флаг остановленного подключения.
    settings: WireSettings,          // Публичные настройки, из которых берётся только origin.
}

/// Часть настроек сервера, используемая для безопасного отображения origin.
#[derive(Deserialize)]
struct WireSettings {
    server_url: Option<String>, // Адрес Zulip, очищаемый до схемы и host.
    label: Option<serde_json::Value>, // Имя подключения, если сервер прислал строку.
}

/// Даёт одному владельцу один сетевой GET подключения, даже если экран сменился.
#[derive(Default)]
pub(super) struct ReadGates {
    owners: Mutex<HashMap<OwnerContext, Weak<AsyncMutex<()>>>>, // Очереди только для живых чтений.
}

impl ReadGates {
    /// Возвращает общую очередь чтений для владельца и убирает закончившиеся очереди.
    fn for_owner(&self, owner: &OwnerContext) -> Arc<AsyncMutex<()>> {
        let mut owners = self.owners.lock().unwrap();
        owners.retain(|_, gate| gate.strong_count() > 0);
        if let Some(gate) = owners.get(owner).and_then(Weak::upgrade) {
            return gate;
        }
        let gate = Arc::new(AsyncMutex::new(()));
        owners.insert(owner.clone(), Arc::downgrade(&gate));
        gate
    }
}

impl MessengerSource {
    /// Читает одну ограниченную страницу аккаунтов для текущего проекта и поколения сессии.
    pub async fn external_accounts_page(
        &self,
        auth: &crate::auth::Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        page_marker: Option<Uuid>,
    ) -> Result<ExternalAccountsPage, ExternalAccountsError> {
        let gate = self.external_account_reads.for_owner(owner);
        let _read = gate.lock().await;
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let mut query = vec![
            ("provider", "zulip".to_owned()),
            ("page_limit", PAGE_LIMIT.to_string()),
            ("sort_key", "uuid".to_owned()),
            ("sort_dir", "asc".to_owned()),
        ];
        if let Some(marker) = page_marker {
            query.push(("page_marker", marker.to_string()));
        }
        let response = self
            .rest
            .bounded_page_response(owner, &token, PATH, &query, MAX_BYTES)
            .await?;
        auth.with_active_generation(owner, generation, || ())?;
        let status = response.status;
        if status.as_u16() == 404 || status.as_u16() == 501 {
            return Err(ExternalAccountsError::Unsupported);
        }
        if status == reqwest::StatusCode::UNAUTHORIZED {
            return Err(SourceError::Unauthorized.into());
        }
        if status == reqwest::StatusCode::FORBIDDEN {
            return Err(SourceError::Forbidden.into());
        }
        if status != reqwest::StatusCode::OK {
            return Err(ExternalAccountsError::Status(status.as_u16()));
        }
        let body = response.body.ok_or(SourceError::InvalidResponse)?;
        let (accounts, next_page_marker) =
            decode_page(&body, owner, page_marker, response.pagination_marker)?;
        Ok(
            auth.with_active_generation(owner, generation, || ExternalAccountsPage {
                accounts,
                next_page_marker,
                owner: owner.clone(),
                generation,
            })?,
        )
    }
}

/// Разбирает и проверяет страницу вместе с серверным маркером следующей страницы.
fn decode_page(
    body: &[u8],
    owner: &OwnerContext,
    page_marker: Option<Uuid>,
    raw_marker: Option<String>,
) -> Result<(Vec<ExternalAccount>, Option<Uuid>), SourceError> {
    decode_provider_page(body, owner, page_marker, raw_marker, None)
}

/// Дополнительно сверяет провайдера, если сервер получил его UUID в фильтре.
fn decode_provider_page(
    body: &[u8],
    owner: &OwnerContext,
    page_marker: Option<Uuid>,
    raw_marker: Option<String>,
    expected_provider: Option<Uuid>,
) -> Result<(Vec<ExternalAccount>, Option<Uuid>), SourceError> {
    let rows: Vec<WireAccount> =
        serde_json::from_slice(body).map_err(|_| SourceError::InvalidResponse)?;
    if rows.len() > PAGE_LIMIT {
        return Err(SourceError::InvalidResponse);
    }
    let mut accounts = Vec::with_capacity(rows.len());
    let mut previous = page_marker;
    for item in rows {
        if previous.is_some_and(|marker| item.uuid <= marker)
            || expected_provider.is_some_and(|provider| item.provider_uuid != Some(provider))
        {
            return Err(SourceError::InvalidResponse);
        }
        previous = Some(item.uuid);
        accounts.push(public_account(item, owner)?);
    }
    let next_page_marker = raw_marker
        .map(|marker| Uuid::parse_str(&marker).map_err(|_| SourceError::InvalidResponse))
        .transpose()?;
    if next_page_marker.is_some_and(|marker| {
        marker.is_nil() || Some(marker) != previous || Some(marker) == page_marker
    }) {
        return Err(SourceError::InvalidResponse);
    }
    Ok((accounts, next_page_marker))
}

/// Проверяет область и публичные поля одной записи Zulip.
fn public_account(item: WireAccount, owner: &OwnerContext) -> Result<ExternalAccount, SourceError> {
    if item.uuid.is_nil()
        || item.provider != "zulip"
        || item.project_id != owner.project_id
        || item
            .owner_user_uuid
            .as_deref()
            .is_some_and(|id| id != owner.user_id)
    {
        return Err(SourceError::InvalidResponse);
    }
    let status = match item.status.as_str() {
        "new" => ExternalAccountStatus::New,
        "syncing" => ExternalAccountStatus::Syncing,
        "active" => ExternalAccountStatus::Active,
        "error" => ExternalAccountStatus::Error,
        _ => return Err(SourceError::InvalidResponse),
    };
    Ok(ExternalAccount {
        id: item.uuid,
        provider: item.provider,
        status,
        disabled: item.disabled,
        origin: item.settings.server_url.as_deref().and_then(safe_origin),
        label: item
            .settings
            .label
            .as_ref()
            .and_then(serde_json::Value::as_str)
            .and_then(safe_label),
    })
}

/// Разрешает короткую подпись без управляющих символов и разрыва строки.
fn safe_label(label: &str) -> Option<String> {
    let label = label.trim();
    if label.is_empty()
        || label.chars().count() > 120
        || label.chars().any(|ch| {
            ch.is_control() || matches!(ch, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
    {
        return None;
    }
    Some(label.to_owned())
}

/// Сохраняет только origin HTTPS и отбрасывает путь, параметры и учётные данные.
fn safe_origin(value: &str) -> Option<String> {
    let url = Url::parse(value).ok()?;
    if url.scheme() != "https"
        || url.host().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    Some(url.origin().ascii_serialization())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Использует короткую безопасную подпись и оставляет запасную подпись для другого формата.
    #[test]
    fn account_label_is_optional_and_safe_to_display() {
        assert_eq!(safe_label("  Команда  ").as_deref(), Some("Команда"));
        assert_eq!(safe_label("Команда\nдругая строка"), None);
        assert_eq!(safe_label("Значение\u{202e}"), None);
        assert_eq!(safe_label(&"а".repeat(121)), None);
        let body = br#"[{"uuid":"00000000-0000-0000-0000-000000000001","provider":"zulip","status":"active","disabled":false,"project_id":"p","settings":{"label":{"value":"ignored"}}}]"#;
        let (accounts, _) = decode_page(body, &owner(), None, None).unwrap();
        assert_eq!(accounts[0].label, None);
    }

    #[test]
    fn safe_origin_discards_path_and_rejects_credentials_and_http() {
        assert_eq!(
            safe_origin("https://zulip.example:443/a?secret=x"),
            Some("https://zulip.example".to_owned())
        );
        assert_eq!(safe_origin("http://zulip.example"), None);
        assert_eq!(safe_origin("https://user:pass@zulip.example"), None);
    }

    fn owner() -> OwnerContext {
        OwnerContext {
            account_id: crate::context::AccountId("account".to_owned()),
            server: "https://workspace.example".to_owned(),
            organization_id: "org".to_owned(),
            project_id: "p".to_owned(),
            user_id: "u".to_owned(),
        }
    }

    #[test]
    fn page_marker_must_match_last_row_and_advance() {
        let body = br#"[{"uuid":"00000000-0000-0000-0000-000000000001","provider":"zulip","status":"active","disabled":false,"project_id":"p","owner_user_uuid":"u","settings":{"server_url":"https://zulip.example"}}]"#;
        let marker = "00000000-0000-0000-0000-000000000001".to_owned();
        assert!(decode_page(body, &owner(), None, Some(marker)).is_ok());
        assert!(decode_page(body, &owner(), None, None).is_ok());
        assert_eq!(
            decode_page(
                body,
                &owner(),
                None,
                Some("00000000-0000-0000-0000-000000000002".to_owned())
            ),
            Err(SourceError::InvalidResponse)
        );
        assert_eq!(
            decode_page(
                body,
                &owner(),
                Some(Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap()),
                Some("00000000-0000-0000-0000-000000000001".to_owned())
            ),
            Err(SourceError::InvalidResponse)
        );
    }

    #[test]
    fn rejects_rows_from_another_project() {
        let body = br#"[{"uuid":"00000000-0000-0000-0000-000000000001","provider":"zulip","status":"active","disabled":false,"project_id":"other","settings":{}}]"#;
        assert_eq!(
            decode_page(body, &owner(), None, None),
            Err(SourceError::InvalidResponse)
        );
    }

    #[test]
    fn decodes_backend_top_level_array_and_ignores_secret_fields() {
        let rows: Vec<WireAccount> = serde_json::from_str(r#"[{"uuid":"00000000-0000-0000-0000-000000000001","provider":"zulip","status":"active","disabled":false,"project_id":"p","owner_user_uuid":"u","settings":{"server_url":"https://zulip.example/path","api_key":"never returned"},"secret":"discarded"}]"#).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].provider, "zulip");
        assert!(!rows[0].disabled);
        assert_eq!(
            safe_origin(rows[0].settings.server_url.as_deref().unwrap()),
            Some("https://zulip.example".to_owned())
        );
    }
}

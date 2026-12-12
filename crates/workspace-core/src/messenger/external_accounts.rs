//! Читает внешние аккаунты и обновляет данные существующего подключения Zulip.
//! Публичные данные и ошибки отделены от ключа. Ответы проверяются в контексте исходного входа.

use std::{
    collections::HashSet, fmt, future::Future, future::poll_fn, pin::pin, sync::Mutex, task::Poll,
};

use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    auth::{Auth, AuthError, Service},
    context::{OwnerContext, SessionGeneration},
    runtime::SourceError,
};

use super::{MessengerSource, rest::read_bounded_body};

const PATH: &str = "/api/workspace/v1/messenger/external_accounts/";
const PAGE_LIMIT: usize = 50;
const MAX_BYTES: usize = 256 * 1024;
const MAX_URL_BYTES: usize = 2048;
const MAX_EMAIL_BYTES: usize = 254;
const MAX_KEY_BYTES: usize = 4096;

/// Ключ выбранной связи в полном контексте входа.
type ZulipConnection = (OwnerContext, SessionGeneration, Uuid);

/// Безопасное состояние внешнего подключения, известное публичному API Workspace.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExternalAccountStatus {
    New,     // Сервер принял запись подключения, синхронизация ещё не началась.
    Syncing, // Сервер синхронизирует данные провайдера.
    Active,  // Сервер подтвердил действующее подключение.
    Error,   // Сервер сообщил об ошибке подключения.
}

/// Публичные сведения о подключении; секреты и произвольный текст сервера сюда не попадают.
#[derive(Clone, Eq, PartialEq)]
pub struct ExternalAccount {
    pub id: Uuid,                      // UUID подключения в Workspace.
    pub provider: String,              // Ключ поддержанного провайдера.
    pub status: ExternalAccountStatus, // Состояние из публичного контракта.
    pub disabled: bool,                // Признак остановленного сервером подключения.
    pub origin: Option<String>,        // Только схема и host HTTPS-адреса провайдера.
    server_url: Option<String>,        // Публичный HTTPS-адрес с путём для заполнения формы.
    email: Option<String>,             // Публичный email Zulip для заполнения формы.
    source: ZulipConnection,           // Исходный вход и UUID записи.
}

impl ExternalAccount {
    /// Возвращает безопасный адрес для заполнения формы, включая путь установки Zulip.
    pub fn server_url(&self) -> Option<&str> {
        self.server_url.as_deref()
    }

    /// Возвращает email, если Workspace передал его в публичных настройках.
    pub fn email(&self) -> Option<&str> {
        self.email.as_deref()
    }
}

impl fmt::Debug for ExternalAccount {
    /// Показывает идентификатор и статус без адресов и сведений о сессии.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExternalAccount")
            .field("id", &self.id)
            .field("provider", &self.provider)
            .field("status", &self.status)
            .field("disabled", &self.disabled)
            .finish_non_exhaustive()
    }
}

/// Полный набор новых данных Zulip для одного запроса без представления для журналов.
pub struct ZulipCredentials {
    server_url: String,         // Нормализованный адрес установки Zulip.
    email: String,              // Email пользователя в Zulip.
    api_key: Zeroizing<String>, // Новый ключ, очищаемый после сборки HTTP-запроса.
}

impl ZulipCredentials {
    /// Проверяет обязательные поля и убирает известные суффиксы API из адреса установки.
    pub fn new(server_url: &str, email: &str, api_key: &str) -> Result<Self, ZulipUpdateError> {
        let server_url = edit_url(server_url.trim()).ok_or(ZulipUpdateError::InvalidSettings)?;
        let path = server_url.path().trim_end_matches('/');
        let path = ["/api/v1", "/json", "/api"]
            .into_iter()
            .find_map(|suffix| path.strip_suffix(suffix))
            .unwrap_or(path)
            .trim_end_matches('/');
        let server_url = format!("{}{path}", server_url.origin().ascii_serialization());
        let email = valid_email(email.trim()).ok_or(ZulipUpdateError::InvalidSettings)?;
        let api_key = api_key.trim();
        if api_key.is_empty()
            || api_key.len() > MAX_KEY_BYTES
            || api_key.chars().any(char::is_control)
        {
            return Err(ZulipUpdateError::InvalidSettings);
        }
        Ok(Self {
            server_url,
            email: email.to_owned(),
            api_key: Zeroizing::new(api_key.to_owned()),
        })
    }
}

/// Безопасный результат отказа обновления. Тело ошибки Workspace не передаётся в UI.
#[derive(Debug, Error)]
pub enum ZulipUpdateError {
    #[error("invalid Zulip connection settings")]
    InvalidSettings, // Адрес, email или ключ не прошли локальную проверку.
    #[error(transparent)]
    Auth(#[from] AuthError), // Вход завершился, сменился или требует подтверждения.
    #[error("Zulip credentials update is forbidden")]
    Forbidden, // Сервер отказал из-за прав или состояния авторизации.
    #[error("Zulip connection was not found")]
    NotFound, // Записи уже нет или она недоступна владельцу.
    #[error("Zulip credentials are already being updated")]
    AlreadyUpdating, // Другая форма уже запустила команду для этой же связи и входа.
    #[error("Zulip credentials update was rejected")]
    Rejected, // Сервер вернул определённый отказ.
    #[error("Zulip credentials update outcome is unknown")]
    OutcomeUnknown, // PUT мог пройти. Клиенту нужно перечитать статус перед повтором.
    #[error("Zulip credentials were accepted but the public status could not be read")]
    StatusUnavailable, // PUT подтверждён, актуальное состояние не удалось получить.
}

/// Общий набор активных изменений Zulip для всех страниц профиля.
#[derive(Default)]
pub(super) struct ZulipUpdateRequests(Mutex<HashSet<ZulipConnection>>); // Занятые связи.

impl ZulipUpdateRequests {
    /// Резервирует связь до получения статуса или завершения запроса с ошибкой.
    fn begin(
        &self,
        connection: &ZulipConnection,
    ) -> Result<PendingZulipUpdate<'_>, ZulipUpdateError> {
        let mut active = self.0.lock().map_err(|_| ZulipUpdateError::Rejected)?;
        if !active.insert(connection.clone()) {
            return Err(ZulipUpdateError::AlreadyUpdating);
        }
        Ok(PendingZulipUpdate {
            requests: self,
            connection: connection.clone(),
        })
    }
}

/// Освобождает связь при любом завершении команды, включая отмену ожидания.
struct PendingZulipUpdate<'a> {
    requests: &'a ZulipUpdateRequests, // Общий набор активных изменений.
    connection: ZulipConnection,       // Связь этой команды.
}

impl Drop for PendingZulipUpdate<'_> {
    /// Снимает резерв, чтобы следующий запрос мог начаться.
    fn drop(&mut self) {
        if let Ok(mut active) = self.requests.0.lock() {
            active.remove(&self.connection);
        }
    }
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
    status: String,                  // Публичное состояние подключения.
    project_id: String,              // Проект-владелец записи.
    owner_user_uuid: Option<String>, // Если сервер прислал, дополнительная проверка пользователя.
    disabled: bool,                  // Флаг остановленного подключения.
    settings: WireSettings,          // Публичные настройки, из которых берётся только origin.
}

/// Часть настроек сервера, используемая для безопасного отображения origin.
#[derive(Deserialize)]
struct WireSettings {
    server_url: Option<String>, // Адрес Zulip для показа origin и заполнения формы.
    email: Option<String>,      // Публичный email, отфильтрованный для заполнения формы.
}

/// Точное тело PUT, где Workspace заменяет настройки подключения целиком.
#[derive(Serialize)]
struct WireUpdate<'a> {
    settings: WireCredentials<'a>, // Только три поля Zulip, которые меняет эта команда.
}

/// Значения, которые передаются только в JSON защищённого запроса.
#[derive(Serialize)]
struct WireCredentials<'a> {
    server_url: &'a str, // Адрес установки Zulip без суффикса API.
    email: &'a str,      // Email пользователя в Zulip.
    api_key: &'a str,    // Новый ключ авторизации Zulip.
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
        let (accounts, next_page_marker) = decode_page(
            &body,
            owner,
            generation,
            page_marker,
            response.pagination_marker,
        )?;
        Ok(
            auth.with_active_generation(owner, generation, || ExternalAccountsPage {
                accounts,
                next_page_marker,
                owner: owner.clone(),
                generation,
            })?,
        )
    }

    /// Обновляет только выбранное подключение этого входа и перечитывает его публичное состояние.
    pub async fn update_zulip_credentials(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        account: &ExternalAccount,
        credentials: ZulipCredentials,
    ) -> Result<ExternalAccount, ZulipUpdateError> {
        let (original_owner, original_generation, original_id) = &account.source;
        if original_owner != owner || *original_generation != generation {
            return Err(AuthError::SessionUnavailable.into());
        }
        if account.provider != "zulip" || account.id != *original_id {
            return Err(ZulipUpdateError::NotFound);
        }
        let _pending = self.zulip_updates.begin(&account.source)?;
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let path = format!("{PATH}{original_id}");
        let request = self
            .rest
            .single_put_request(
                owner,
                &token,
                &path,
                WireUpdate {
                    settings: WireCredentials {
                        server_url: &credentials.server_url,
                        email: &credentials.email,
                        api_key: &credentials.api_key,
                    },
                },
            )
            .map_err(|_| ZulipUpdateError::Rejected)?;
        drop(credentials);
        let mut response = pin!(request.send());
        // Если вход отозван, останавливаем ожидание запроса и больше не используем этот ответ.
        let response = poll_fn(|cx| {
            match auth.with_active_generation(owner, generation, || response.as_mut().poll(cx)) {
                Ok(result) => result.map(Ok),
                Err(error) => Poll::Ready(Err(error)),
            }
        })
        .await?;
        auth.with_active_generation(owner, generation, || ())?;
        let response = response.map_err(|_| ZulipUpdateError::OutcomeUnknown)?;
        match response.status() {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
                return Err(ZulipUpdateError::Forbidden);
            }
            StatusCode::NOT_FOUND => return Err(ZulipUpdateError::NotFound),
            StatusCode::REQUEST_TIMEOUT | StatusCode::TOO_MANY_REQUESTS => {
                return Err(ZulipUpdateError::OutcomeUnknown);
            }
            status if status.is_client_error() => return Err(ZulipUpdateError::Rejected),
            _ => return Err(ZulipUpdateError::OutcomeUnknown),
        }
        let receipt = read_bounded_body(response, MAX_BYTES).await;
        auth.with_active_generation(owner, generation, || ())?;
        let receipt = Zeroizing::new(
            receipt
                .map_err(|_| ZulipUpdateError::OutcomeUnknown)?
                .ok_or(ZulipUpdateError::OutcomeUnknown)?,
        );
        decode_account(&receipt, owner, generation, *original_id)
            .map_err(|_| ZulipUpdateError::OutcomeUnknown)?;
        drop(receipt);

        auth.with_active_generation(owner, generation, || ())?;
        let response = self
            .rest
            .bounded_page_response(owner, &token, &path, &[], MAX_BYTES)
            .await;
        auth.with_active_generation(owner, generation, || ())?;
        let response = response.map_err(|_| ZulipUpdateError::StatusUnavailable)?;
        let status = response.body.ok_or(ZulipUpdateError::StatusUnavailable)?;
        let updated = decode_account(&status, owner, generation, *original_id)
            .map_err(|_| ZulipUpdateError::StatusUnavailable)?;
        Ok(auth.with_active_generation(owner, generation, || updated)?)
    }
}

/// Разбирает и проверяет страницу вместе с серверным маркером следующей страницы.
fn decode_page(
    body: &[u8],
    owner: &OwnerContext,
    generation: SessionGeneration,
    page_marker: Option<Uuid>,
    raw_marker: Option<String>,
) -> Result<(Vec<ExternalAccount>, Option<Uuid>), SourceError> {
    let rows: Vec<WireAccount> =
        serde_json::from_slice(body).map_err(|_| SourceError::InvalidResponse)?;
    if rows.len() > PAGE_LIMIT {
        return Err(SourceError::InvalidResponse);
    }
    let mut accounts = Vec::with_capacity(rows.len());
    let mut previous = page_marker;
    for item in rows {
        if previous.is_some_and(|marker| item.uuid <= marker) {
            return Err(SourceError::InvalidResponse);
        }
        previous = Some(item.uuid);
        accounts.push(item.into_public(owner, generation)?);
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

/// Разбирает ответ по одному UUID и проверяет, что сервер вернул нужное подключение.
fn decode_account(
    body: &[u8],
    owner: &OwnerContext,
    generation: SessionGeneration,
    id: Uuid,
) -> Result<ExternalAccount, SourceError> {
    let account: WireAccount =
        serde_json::from_slice(body).map_err(|_| SourceError::InvalidResponse)?;
    if account.uuid != id {
        return Err(SourceError::InvalidResponse);
    }
    account.into_public(owner, generation)
}

impl WireAccount {
    /// Сверяет провайдера и владельца, после чего оставляет только безопасные поля.
    fn into_public(
        self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<ExternalAccount, SourceError> {
        if self.uuid.is_nil()
            || self.provider != "zulip"
            || self.project_id != owner.project_id
            || self
                .owner_user_uuid
                .as_deref()
                .is_some_and(|id| id != owner.user_id)
        {
            return Err(SourceError::InvalidResponse);
        }
        let status = match self.status.as_str() {
            "new" => ExternalAccountStatus::New,
            "syncing" => ExternalAccountStatus::Syncing,
            "active" => ExternalAccountStatus::Active,
            "error" => ExternalAccountStatus::Error,
            _ => return Err(SourceError::InvalidResponse),
        };
        let server_url = self.settings.server_url.as_deref();
        Ok(ExternalAccount {
            id: self.uuid,
            provider: self.provider,
            status,
            disabled: self.disabled,
            origin: server_url.and_then(safe_origin),
            server_url: server_url.and_then(edit_url).map(Into::into),
            email: self
                .settings
                .email
                .as_deref()
                .and_then(valid_email)
                .map(str::to_owned),
            source: (owner.clone(), generation, self.uuid),
        })
    }
}

/// Принимает HTTPS-адрес установки с путём, безопасный для заполнения формы.
fn edit_url(value: &str) -> Option<Url> {
    let (scheme, address) = value.split_once("://")?;
    if !scheme.eq_ignore_ascii_case("https")
        || address.starts_with('/')
        || value.len() > MAX_URL_BYTES
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || ch == '\\')
    {
        return None;
    }
    let url = Url::parse(value).ok()?;
    if url.scheme() != "https"
        || !url.host_str().is_some_and(valid_host)
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    Some(url)
}

/// Проверяет, что в имени узла нет пустых частей между точками.
fn valid_host(value: &str) -> bool {
    value.split('.').all(|label| !label.is_empty())
}

/// Пропускает email с доменом ограниченной длины без пробелов и управляющих символов.
fn valid_email(value: &str) -> Option<&str> {
    let (local, domain) = value.split_once('@')?;
    (value.len() <= MAX_EMAIL_BYTES
        && !local.is_empty()
        && domain.contains('.')
        && valid_host(domain)
        && !domain.contains('@')
        && !value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control()))
    .then_some(value)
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

    /// Проверяет нормализацию адреса и обязательность всех новых данных.
    #[test]
    fn update_settings_require_a_safe_https_url_email_and_new_key() {
        let account = ZulipCredentials::new(
            " HTTPS://ZULIP.EXAMPLE:443/team/json/// ",
            " x+y@z.test ",
            " key ",
        )
        .unwrap();
        assert_eq!(account.server_url, "https://zulip.example/team");
        assert_eq!(account.email, "x+y@z.test");
        assert_eq!(account.api_key.as_str(), "key");
        let root = ZulipCredentials::new("https://api/", "user@example.org", "key").unwrap();
        assert_eq!(root.server_url, "https://api");
        for url in [
            "https:zulip.example",
            "http://zulip.example",
            "https://zulip.example?token=abc",
            "https://zulip.example/#fragment",
            "https://user:password@zulip.example",
            "https://.zulip.example",
            "https://zulip..example",
            "https://zulip.example.",
        ] {
            assert!(matches!(
                ZulipCredentials::new(url, "user@example.org", "key"),
                Err(ZulipUpdateError::InvalidSettings)
            ));
        }
        assert!(
            ZulipCredentials::new("https://[::1]:9443/team", "user@example.org", "key").is_ok()
        );
        for (email, key) in [
            ("", "key"),
            ("user", "key"),
            ("user@example", "key"),
            ("user@example.org", "   "),
        ] {
            assert!(matches!(
                ZulipCredentials::new("https://zulip.example", email, key),
                Err(ZulipUpdateError::InvalidSettings)
            ));
        }
    }

    /// Проверяет, что на карточке остаётся только origin HTTPS-адреса.
    #[test]
    fn safe_origin_discards_path_and_rejects_credentials_and_http() {
        assert_eq!(
            safe_origin("https://zulip.example:443/a?secret=x"),
            Some("https://zulip.example".to_owned())
        );
        assert_eq!(safe_origin("http://zulip.example"), None);
        assert_eq!(safe_origin("https://user:pass@zulip.example"), None);
    }

    /// Создаёт владельца для проверки строк Workspace API.
    fn owner() -> OwnerContext {
        OwnerContext {
            account_id: crate::context::AccountId("account".to_owned()),
            server: "https://workspace.example".to_owned(),
            organization_id: "org".to_owned(),
            project_id: "p".to_owned(),
            user_id: "u".to_owned(),
        }
    }

    /// Проверяет маркер продолжения для страницы в порядке UUID.
    #[test]
    fn page_marker_must_match_last_row_and_advance() {
        let body = br#"[{"uuid":"00000000-0000-0000-0000-000000000001","provider":"zulip","status":"active","disabled":false,"project_id":"p","owner_user_uuid":"u","settings":{"server_url":"https://zulip.example"}}]"#;
        let marker = "00000000-0000-0000-0000-000000000001".to_owned();
        assert!(decode_page(body, &owner(), SessionGeneration(1), None, Some(marker)).is_ok());
        assert!(decode_page(body, &owner(), SessionGeneration(1), None, None).is_ok());
        assert_eq!(
            decode_page(
                body,
                &owner(),
                SessionGeneration(1),
                None,
                Some("00000000-0000-0000-0000-000000000002".to_owned())
            ),
            Err(SourceError::InvalidResponse)
        );
        assert_eq!(
            decode_page(
                body,
                &owner(),
                SessionGeneration(1),
                Some(Uuid::parse_str("00000000-0000-0000-0000-000000000001").unwrap()),
                Some("00000000-0000-0000-0000-000000000001".to_owned())
            ),
            Err(SourceError::InvalidResponse)
        );
    }

    /// Отклоняет запись, если она появилась за пределами проекта владельца.
    #[test]
    fn rejects_rows_from_another_project() {
        let body = br#"[{"uuid":"00000000-0000-0000-0000-000000000001","provider":"zulip","status":"active","disabled":false,"project_id":"other","settings":{}}]"#;
        assert_eq!(
            decode_page(body, &owner(), SessionGeneration(1), None, None),
            Err(SourceError::InvalidResponse)
        );
    }

    /// Читает массив Workspace API, пропуская ключи и неизвестные поля.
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

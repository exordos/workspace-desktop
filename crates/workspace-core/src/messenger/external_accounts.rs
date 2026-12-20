//! Читает подключения Zulip и выполняет команды подключения, обновления и отвязки.
//! Команды проверяют исходный вход, а спорные результаты сверяют чтением.

mod commands;

pub use commands::{ConnectZulip, ZulipConnectError, ZulipConnectReceipt, ZulipConnectState};

use std::{
    collections::{HashMap, HashSet},
    fmt,
    future::Future,
    future::poll_fn,
    pin::pin,
    sync::{Arc, Mutex, Weak},
    task::Poll,
};

use reqwest::{StatusCode, Url};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::Mutex as AsyncMutex;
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

/// Ключ операции на стороне сервера, сохраняется при повторном входе владельца.
type ZulipMutationKey = (OwnerContext, Uuid);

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
    pub label: Option<String>,         // Короткое безопасное имя из публичных настроек.
    server_url: Option<String>,        // Публичный HTTPS-адрес с путём для заполнения формы.
    email: Option<String>,             // Публичный email Zulip для заполнения формы.
    source: ZulipConnection,           // Исходный вход и UUID записи.
    read_revision: u64,                // Локальная ревизия на момент отправки GET.
}

impl ExternalAccount {
    /// Сверяет исходный вход, провайдера и UUID перед изменением записи.
    fn validate_zulip(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<Uuid, ZulipUpdateError> {
        let (original_owner, original_generation, original_id) = &self.source;
        if original_owner != owner || *original_generation != generation {
            return Err(AuthError::SessionUnavailable.into());
        }
        if self.provider != "zulip" || self.id != *original_id {
            return Err(ZulipUpdateError::NotFound);
        }
        Ok(*original_id)
    }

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

/// Итог отвязки или сверки, который можно показать владельцу подключения.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ZulipUnlinkOutcome {
    Unlinked,    // DELETE подтверждён или запись отсутствует в полном списке владельца.
    StillLinked, // Сверка нашла запись. Для новой попытки требуется отдельное действие.
}

/// Безопасный отказ отвязки без текста ответа Workspace.
#[derive(Debug, Error)]
pub enum ZulipUnlinkError {
    #[error(transparent)]
    Auth(#[from] AuthError), // Вход завершился, сменился или требует подтверждения.
    #[error("Zulip unlink is forbidden")]
    Forbidden, // Сервер отказал из-за прав или состояния авторизации.
    #[error("invalid Zulip connection")]
    NotFound, // Запись не соответствует исходному провайдеру или UUID.
    #[error("Zulip connection is already being changed")]
    AlreadyUpdating, // Другая команда уже меняет или сверяет эту запись.
    #[error("Zulip unlink was rejected")]
    Rejected, // Сервер вернул определённый отказ или запрос не удалось подготовить.
    #[error("Zulip unlink outcome is unknown")]
    OutcomeUnknown, // Следующее действие должно только перечитать список.
}

/// Состояние отвязки по UUID и владельцу, включая период между двумя входами.
#[derive(Clone, Copy, Eq, PartialEq)]
enum UnlinkState {
    Pending,  // DELETE мог пройти. Нужна сверка, прежде чем отправлять новый DELETE.
    Unlinked, // Связь удалена. Старый снимок нельзя использовать для изменений.
}

/// Общий набор активных изменений и результатов отвязки для всех страниц профиля.
#[derive(Default)]
pub(super) struct ZulipUpdateRequests(Mutex<ZulipMutations>); // Состояние защищено одним замком.

/// Команды и результаты учитываются по ключу сервера, одинаковому во всех поколениях владельца.
#[derive(Default)]
struct ZulipMutations {
    active: HashSet<ZulipMutationKey>, // Записи с активной командой изменения или сверки.
    pending_unlinks: HashSet<ZulipMutationKey>, // Отвязки, исход которых ещё надо сверить.
    last_unlink: HashMap<ZulipMutationKey, u64>, // Ревизия, с которой новые снимки снова допустимы.
    revision: u64,                     // Увеличивается после каждой подтверждённой отвязки.
}

impl ZulipMutations {
    /// Сравнивает снимок с последней подтверждённой отвязкой и проверяет спорные операции.
    fn unlink_state(&self, key: &ZulipMutationKey, read_revision: u64) -> Option<UnlinkState> {
        if self
            .last_unlink
            .get(key)
            .is_some_and(|revision| read_revision < *revision)
        {
            Some(UnlinkState::Unlinked)
        } else if self.pending_unlinks.contains(key) {
            Some(UnlinkState::Pending)
        } else {
            None
        }
    }
}

impl ZulipUpdateRequests {
    /// Резервирует запись до получения статуса или завершения запроса с ошибкой.
    fn begin(
        &self,
        owner: &OwnerContext,
        id: Uuid,
        read_revision: u64,
    ) -> Result<PendingZulipUpdate<'_>, ZulipUpdateError> {
        let key = (owner.clone(), id);
        let mut state = self.0.lock().map_err(|_| ZulipUpdateError::Rejected)?;
        if !state.active.insert(key.clone()) {
            return Err(ZulipUpdateError::AlreadyUpdating);
        }
        Ok(PendingZulipUpdate {
            requests: self,
            unlink: state.unlink_state(&key, read_revision),
            key,
        })
    }

    /// Возвращает ревизию, которую получат строки нового запроса чтения.
    fn read_revision(&self) -> Result<u64, SourceError> {
        let state = self.0.lock().map_err(|_| SourceError::InvalidResponse)?;
        Ok(state.revision)
    }

    /// Проверяет состояние отвязки для снимка без запуска команды.
    fn unlink_state(&self, account: &ExternalAccount) -> Option<UnlinkState> {
        let (owner, _, id) = &account.source;
        self.0
            .lock()
            .ok()?
            .unlink_state(&(owner.clone(), *id), account.read_revision)
    }
}

/// Освобождает запись при любом завершении команды и сохраняет итог отвязки.
struct PendingZulipUpdate<'a> {
    requests: &'a ZulipUpdateRequests, // Общий набор активных изменений.
    key: ZulipMutationKey,             // Владелец и UUID записи этой команды.
    unlink: Option<UnlinkState>,       // Состояние отвязки на момент резервирования.
}

impl PendingZulipUpdate<'_> {
    /// Сохраняет промежуточный или окончательный результат отдельно от активной команды.
    fn set_unlink(&self, unlink: Option<UnlinkState>) -> Result<(), ZulipUnlinkError> {
        let mut state = self
            .requests
            .0
            .lock()
            .map_err(|_| ZulipUnlinkError::OutcomeUnknown)?;
        match unlink {
            Some(UnlinkState::Pending) => {
                state.pending_unlinks.insert(self.key.clone());
            }
            Some(UnlinkState::Unlinked) => {
                state.revision += 1;
                let revision = state.revision;
                state.last_unlink.insert(self.key.clone(), revision);
                state.pending_unlinks.remove(&self.key);
            }
            None => {
                state.pending_unlinks.remove(&self.key);
            }
        }
        Ok(())
    }
}

impl Drop for PendingZulipUpdate<'_> {
    /// Снимает резерв, чтобы следующий запрос мог начаться.
    fn drop(&mut self) {
        if let Ok(mut state) = self.requests.0.lock() {
            state.active.remove(&self.key);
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
    server_url: Option<String>, // Адрес Zulip для показа origin и заполнения формы.
    label: Option<serde_json::Value>, // Имя подключения, если сервер прислал строку.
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
        self.read_external_accounts_page(auth, owner, generation, page_marker, None)
            .await
    }

    /// Читает страницу и при сверке проверяет продолжение даже при пропуске маркера.
    async fn read_external_accounts_page(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        page_marker: Option<Uuid>,
        reconcile_id: Option<Uuid>,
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
        let read_revision = self.zulip_updates.read_revision()?;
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
        let (mut accounts, next_page_marker) = decode_page(
            &body,
            owner,
            generation,
            page_marker,
            response.pagination_marker,
        )?;
        // Для подтверждения отсутствия нужен фактический лимит страницы из контракта GET.
        let mut next_page_marker = next_page_marker;
        if let Some(id) = reconcile_id
            && !accounts.iter().any(|account| account.id == id)
        {
            let limit = response
                .pagination_limit
                .as_deref()
                .and_then(|limit| limit.parse::<usize>().ok())
                .filter(|limit| (1..=PAGE_LIMIT).contains(limit))
                .ok_or(SourceError::InvalidResponse)?;
            if accounts.len() > limit || (next_page_marker.is_some() && accounts.len() != limit) {
                return Err(SourceError::InvalidResponse.into());
            }
            // Даже без маркера полная страница может быть усечённым списком.
            if accounts.len() == limit && next_page_marker.is_none() {
                next_page_marker = accounts.last().map(|account| account.id);
            }
        }
        // Маркер относится к исходной странице сервера и не зависит от локальной фильтрации.
        // Снимок, запрошенный до отвязки, не может заново показать исчезнувшую запись.
        accounts.retain_mut(|account| {
            account.read_revision = read_revision;
            self.zulip_updates.unlink_state(account) != Some(UnlinkState::Unlinked)
        });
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
        let original_id = account.validate_zulip(owner, generation)?;
        auth.with_active_generation(owner, generation, || ())?;
        let pending = self
            .zulip_updates
            .begin(owner, original_id, account.read_revision)?;
        match pending.unlink {
            Some(UnlinkState::Pending) => return Err(ZulipUpdateError::AlreadyUpdating),
            Some(UnlinkState::Unlinked) => return Err(ZulipUpdateError::NotFound),
            None => {}
        }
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
        decode_account(&receipt, owner, generation, original_id)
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
        let mut updated = decode_account(&status, owner, generation, original_id)
            .map_err(|_| ZulipUpdateError::StatusUnavailable)?;
        // Общий резерв удерживается до ответа PUT, поэтому исходный снимок ещё действителен.
        updated.read_revision = account.read_revision;
        Ok(auth.with_active_generation(owner, generation, || updated)?)
    }

    /// Проверяет, нужен ли новый запрос чтения для ответа о предыдущей отвязке.
    pub fn zulip_unlink_needs_reconciliation(&self, account: &ExternalAccount) -> bool {
        self.zulip_updates.unlink_state(account) == Some(UnlinkState::Pending)
    }

    /// Отвязывает выбранный Zulip или сначала сверяет результат предыдущей попытки.
    pub async fn unlink_zulip_account(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        account: &ExternalAccount,
    ) -> Result<ZulipUnlinkOutcome, ZulipUnlinkError> {
        self.resolve_zulip_unlink(auth, owner, generation, account, true)
            .await
    }

    /// Сверяет состояние предыдущей отвязки без отправки DELETE.
    pub async fn reconcile_zulip_unlink(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        account: &ExternalAccount,
    ) -> Result<ZulipUnlinkOutcome, ZulipUnlinkError> {
        self.resolve_zulip_unlink(auth, owner, generation, account, false)
            .await
    }

    /// Занимает общий резерв записи и выбирает отправку команды или сверку.
    async fn resolve_zulip_unlink(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        account: &ExternalAccount,
        allow_delete: bool,
    ) -> Result<ZulipUnlinkOutcome, ZulipUnlinkError> {
        let id = account
            .validate_zulip(owner, generation)
            .map_err(|error| match error {
                ZulipUpdateError::Auth(error) => ZulipUnlinkError::Auth(error),
                _ => ZulipUnlinkError::NotFound,
            })?;
        auth.with_active_generation(owner, generation, || ())?;
        let pending = self
            .zulip_updates
            .begin(owner, id, account.read_revision)
            .map_err(|error| match error {
                ZulipUpdateError::AlreadyUpdating => ZulipUnlinkError::AlreadyUpdating,
                _ => ZulipUnlinkError::Rejected,
            })?;
        match pending.unlink {
            Some(UnlinkState::Unlinked) => return Ok(ZulipUnlinkOutcome::Unlinked),
            Some(UnlinkState::Pending) => {}
            None if !allow_delete => return Ok(ZulipUnlinkOutcome::StillLinked),
            None => {
                let token = auth
                    .access_token_for_generation(owner, Service::Messenger, generation)
                    .await?;
                let request = self
                    .rest
                    .single_delete_request(owner, &token, &format!("{PATH}{id}"))
                    .map_err(|_| ZulipUnlinkError::Rejected)?;
                // После первого опроса запроса сервер уже мог принять DELETE.
                auth.with_active_generation(owner, generation, || {
                    pending.set_unlink(Some(UnlinkState::Pending))
                })??;
                let mut response = pin!(request.send());
                let response = poll_fn(|cx| {
                    match auth
                        .with_active_generation(owner, generation, || response.as_mut().poll(cx))
                    {
                        Ok(result) => result.map(Ok),
                        Err(error) => Poll::Ready(Err(error)),
                    }
                })
                .await?;
                match response.map(|response| response.status()) {
                    Ok(StatusCode::OK | StatusCode::NO_CONTENT) => {
                        pending.set_unlink(Some(UnlinkState::Unlinked))?;
                        auth.with_active_generation(owner, generation, || ())?;
                        return Ok(ZulipUnlinkOutcome::Unlinked);
                    }
                    Ok(StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) => {
                        pending.set_unlink(None)?;
                        auth.with_active_generation(owner, generation, || ())?;
                        return Err(ZulipUnlinkError::Forbidden);
                    }
                    Ok(status)
                        if status.is_client_error()
                            && !matches!(
                                status,
                                StatusCode::NOT_FOUND
                                    | StatusCode::REQUEST_TIMEOUT
                                    | StatusCode::TOO_MANY_REQUESTS
                            ) =>
                    {
                        pending.set_unlink(None)?;
                        auth.with_active_generation(owner, generation, || ())?;
                        return Err(ZulipUnlinkError::Rejected);
                    }
                    _ => {}
                }
            }
        }
        self.reconcile_zulip_account(auth, owner, generation, id, &pending)
            .await
    }

    /// Сверяет UUID по страницам своего владельца и признаёт отсутствие только в конце списка.
    async fn reconcile_zulip_account(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        pending: &PendingZulipUpdate<'_>,
    ) -> Result<ZulipUnlinkOutcome, ZulipUnlinkError> {
        let mut marker = None;
        loop {
            let page = self
                .read_external_accounts_page(auth, owner, generation, marker, Some(id))
                .await
                .map_err(|error| match error {
                    ExternalAccountsError::Auth(error) => ZulipUnlinkError::Auth(error),
                    _ => ZulipUnlinkError::OutcomeUnknown,
                })?;
            let resolution = if page.accounts.iter().any(|account| account.id == id) {
                Some((None, ZulipUnlinkOutcome::StillLinked))
            } else if page.next_page_marker.is_none() {
                Some((Some(UnlinkState::Unlinked), ZulipUnlinkOutcome::Unlinked))
            } else {
                None
            };
            if let Some((state, outcome)) = resolution {
                return auth.with_active_generation(owner, generation, || {
                    pending.set_unlink(state)?;
                    Ok(outcome)
                })?;
            }
            marker = page.next_page_marker;
        }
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
    decode_provider_page(body, owner, generation, page_marker, raw_marker, None)
}

/// Дополнительно сверяет провайдера, если сервер получил его UUID в фильтре.
fn decode_provider_page(
    body: &[u8],
    owner: &OwnerContext,
    generation: SessionGeneration,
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
            label: self
                .settings
                .label
                .as_ref()
                .and_then(serde_json::Value::as_str)
                .and_then(safe_label),
            server_url: server_url.and_then(edit_url).map(Into::into),
            email: self
                .settings
                .email
                .as_deref()
                .and_then(valid_email)
                .map(str::to_owned),
            source: (owner.clone(), generation, self.uuid),
            read_revision: 0,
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

    /// Использует короткую безопасную подпись и оставляет запасную подпись для другого формата.
    #[test]
    fn account_label_is_optional_and_safe_to_display() {
        assert_eq!(safe_label("  Команда  ").as_deref(), Some("Команда"));
        assert_eq!(safe_label("Команда\nдругая строка"), None);
        assert_eq!(safe_label("Значение\u{202e}"), None);
        assert_eq!(safe_label(&"а".repeat(121)), None);
        let body = br#"[{"uuid":"00000000-0000-0000-0000-000000000001","provider":"zulip","status":"active","disabled":false,"project_id":"p","settings":{"label":{"value":"ignored"}}}]"#;
        let (accounts, _) = decode_page(body, &owner(), SessionGeneration(1), None, None).unwrap();
        assert_eq!(accounts[0].label, None);
    }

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

//! Выполняет одну команду подключения Zulip и сверяет исход записи через Workspace.
//! Сначала описаны вход и результат, затем порядок записи, сверки и проверки ответа.

use std::sync::Arc;

use reqwest::{StatusCode, Url};
use serde::Serialize;
use thiserror::Error;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    auth::{AuthError, Service},
    context::{OwnerContext, SessionGeneration},
    runtime::SourceError,
    storage::{Storage, StorageError, ZulipAttempt, ZulipAttemptStage},
    sync::Sync,
};

use super::{MAX_BYTES, PAGE_LIMIT, ReadGates, WireAccount, decode_page, decode_provider_page};
use crate::messenger::{
    MessengerSource,
    rest::{RestClient, read_bounded_body},
};

const CREATE_PATH: &str = "/api/workspace/v1/external_accounts/";

/// Данные команды. Ключ остаётся в памяти и очищается после подготовки HTTP-запроса.
pub struct ConnectZulip {
    server_url: Url,            // HTTPS-адрес Zulip, включая базовый путь.
    email: String,              // Email пользователя в Zulip.
    api_key: Zeroizing<String>, // Секрет только для POST в Workspace.
}

impl ConnectZulip {
    /// Проверяет размеры и форму полей без сетевых обращений.
    pub fn new(
        server_url: String,
        email: String,
        api_key: String,
    ) -> Result<Self, ZulipConnectError> {
        let api_key = Zeroizing::new(api_key);
        let email = email.trim();
        if server_url.len() > 2_048
            || email.len() > 254
            || !email.split_once('@').is_some_and(|(local, domain)| {
                !local.is_empty() && !domain.is_empty() && !domain.contains('@')
            })
            || email
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
            || api_key.is_empty()
            || api_key.len() > 4_096
            || api_key
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
        {
            return Err(ZulipConnectError::InvalidInput);
        }
        let server_url =
            Url::parse(server_url.trim()).map_err(|_| ZulipConnectError::InvalidInput)?;
        if server_url.scheme() != "https"
            || !server_url.has_host()
            || !server_url.username().is_empty()
            || server_url.password().is_some()
            || server_url.query().is_some()
            || server_url.fragment().is_some()
        {
            return Err(ZulipConnectError::InvalidInput);
        }
        Ok(Self {
            server_url,
            email: email.to_owned(),
            api_key,
        })
    }
}

/// Исход создания записи Workspace. Подключение может ещё синхронизироваться.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ZulipConnectState {
    Accepted, // Workspace подтвердил приём команды.
    Unknown,  // Команда могла примениться. Можно запросить сверку.
}

/// Безопасные данные последней отправки для окна и ручной сверки.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ZulipConnectReceipt {
    pub submitted_id: Uuid,       // UUID, указанный при создании.
    pub state: ZulipConnectState, // Известно ли, что Workspace принял команду.
}

/// Причина, по которой не удалось запустить подключение или сверку.
#[derive(Debug, Error)]
pub enum ZulipConnectError {
    #[error("invalid Zulip connection data")]
    InvalidInput, // Адрес или учётные данные не подходят для команды.
    #[error("another Zulip operation is running for this Workspace account")]
    Busy, // Для владельца уже идёт подключение или сверка.
    #[error(transparent)]
    Auth(#[from] AuthError), // Вход недоступен или его поколение изменилось.
    #[error("could not update the local Zulip connection record")]
    LocalStorage, // Профиль не смог прочитать или зафиксировать состояние команды.
    #[error("Workspace rejected the access token")]
    Unauthorized, // Сервер отклонил токен Workspace.
    #[error("Workspace denied access to the external account operation")]
    Forbidden, // Сервер не разрешил создание или чтение.
    #[error("Workspace does not provide this external account operation")]
    Unsupported, // Целевой сервер не предоставляет операцию.
    #[error("Workspace could not confirm read access for Zulip account creation")]
    Temporary, // Проверка чтения не удалась до отправки команды.
    #[error("Workspace rejected Zulip account creation with HTTP {0}")]
    Rejected(u16), // Получен окончательный отказ без создания записи.
}

/// Узкий контракт POST. Владелец и проект определяются сервером по токену Workspace.
#[derive(Serialize)]
struct CreatePayload<'a> {
    uuid: Uuid,                   // UUID одной логической попытки.
    provider: &'static str,       // Поддерживаемый тип подключения.
    settings: CreateSettings<'a>, // Введённые данные Zulip.
}

/// Заимствует данные до сериализации HTTP-запроса.
#[derive(Serialize)]
struct CreateSettings<'a> {
    server_url: &'a str, // Базовый HTTPS-адрес Zulip.
    email: &'a str,      // Email пользователя Zulip.
    api_key: &'a str,    // Ключ Zulip, используемый только для этого запроса.
}

/// Удерживает право на команду, даже если окно перестало ждать ответ.
struct WritePermit {
    sync: Arc<Sync>,     // Профиль, которому принадлежит команда.
    owner: OwnerContext, // Владелец занятой операции.
}

impl Drop for WritePermit {
    /// Освобождает владельца после последнего шага команды или сверки.
    fn drop(&mut self) {
        self.sync
            .zulip_connection_flights
            .lock()
            .unwrap()
            .remove(&self.owner);
    }
}

/// Передаёт неизменную область выполнения в HTTP и локальную запись.
#[derive(Clone)]
struct Command {
    sync: Arc<Sync>,                  // Авторизация и SQLite текущего профиля.
    rest: Arc<RestClient>,            // HTTPS-маршрут Workspace с отключёнными повторами POST.
    reads: Arc<ReadGates>,            // Та же очередь GET, что и у списка.
    owner: OwnerContext,              // Владелец операции и локальной записи.
    generation: SessionGeneration,    // Поколение, которое начало команду.
    permit: Option<Arc<WritePermit>>, // Держит владельца до конца фоновых шагов, включая запись.
}

impl MessengerSource {
    /// Отправляет связь с Zulip один раз и сохраняет исход независимо от жизни окна.
    pub async fn connect_zulip(
        &self,
        sync: &Arc<Sync>,
        owner: &OwnerContext,
        generation: SessionGeneration,
        input: ConnectZulip,
    ) -> Result<ZulipConnectReceipt, ZulipConnectError> {
        let command = Command::new(self, sync, owner, generation).claim()?;
        tokio::spawn(async move { command.connect(input).await })
            .await
            .map_err(|_| ZulipConnectError::LocalStorage)?
    }

    /// Читает безопасный исход последней отправки. Подготовка без отправки скрыта.
    pub async fn zulip_connection_attempt(
        &self,
        sync: &Arc<Sync>,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<Option<ZulipConnectReceipt>, ZulipConnectError> {
        Ok(Command::new(self, sync, owner, generation)
            .load()
            .await?
            .and_then(public_receipt))
    }

    /// Сверяет ранее начатую связь чтением. Повторный POST не требуется.
    pub async fn check_zulip_connection(
        &self,
        sync: &Arc<Sync>,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<Option<ZulipConnectReceipt>, ZulipConnectError> {
        let command = Command::new(self, sync, owner, generation).claim()?;
        tokio::spawn(async move {
            let Some(attempt) = command.load().await? else {
                return Ok(None);
            };
            if attempt.stage == ZulipAttemptStage::Prepared {
                return Ok(None);
            }
            command.reconcile(attempt).await.map(Some)
        })
        .await
        .map_err(|_| ZulipConnectError::LocalStorage)?
    }
}

impl Command {
    /// Запоминает службы исходного профиля и входа.
    fn new(
        source: &MessengerSource,
        sync: &Arc<Sync>,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Self {
        Self {
            sync: sync.clone(),
            rest: source.rest.clone(),
            reads: source.external_account_reads.clone(),
            owner: owner.clone(),
            generation,
            permit: None,
        }
    }

    /// Допускает одну изменяющую попытку или сверку на владельца, включая смену поколения.
    fn claim(mut self) -> Result<Self, ZulipConnectError> {
        self.check_session()?;
        if !self
            .sync
            .zulip_connection_flights
            .lock()
            .unwrap()
            .insert(self.owner.clone())
        {
            return Err(ZulipConnectError::Busy);
        }
        self.permit = Some(Arc::new(WritePermit {
            sync: self.sync.clone(),
            owner: self.owner.clone(),
        }));
        Ok(self)
    }

    /// Выполняет операцию SQLite вне сетевого потока и под защитой исходного поколения.
    async fn database<T: Send + 'static>(
        &self,
        run: impl FnOnce(&Self, &Storage) -> Result<T, StorageError> + Send + 'static,
    ) -> Result<T, ZulipConnectError> {
        // Копия держит допуск, даже если сетевой исполнитель остановится во время записи.
        let command = self.clone();
        tokio::task::spawn_blocking(move || {
            command
                .sync
                .auth()
                .with_active_generation(&command.owner, command.generation, || {
                    run(&command, command.sync.storage())
                })?
                .map_err(|_| ZulipConnectError::LocalStorage)
        })
        .await
        .map_err(|_| ZulipConnectError::LocalStorage)?
    }

    /// Читает последнюю запись команды своего входа.
    async fn load(&self) -> Result<Option<ZulipAttempt>, ZulipConnectError> {
        self.database(|command, storage| storage.zulip_attempt(&command.owner))
            .await
    }

    /// Берёт токен только у поколения, которое запустило операцию.
    async fn token(&self) -> Result<String, AuthError> {
        self.sync
            .auth()
            .access_token_for_generation(&self.owner, Service::Messenger, self.generation)
            .await
    }

    /// Проверяет, что исходный вход ещё имеет право получать результат.
    fn check_session(&self) -> Result<(), AuthError> {
        self.sync
            .auth()
            .with_active_generation(&self.owner, self.generation, || ())
    }

    /// Готовит локальную запись, делает один POST и при необходимости сверяет неизвестный исход.
    async fn connect(&self, input: ConnectZulip) -> Result<ZulipConnectReceipt, ZulipConnectError> {
        if let Some(attempt) = self.load().await?
            && attempt.stage == ZulipAttemptStage::Unknown
        {
            return public_receipt(attempt).ok_or(ZulipConnectError::LocalStorage);
        }
        let token = self.token().await?;
        self.require_read_access(&token).await?;

        let submitted_id = Uuid::new_v4();
        if let Some(existing) = self
            .database(move |command, storage| {
                storage.prepare_zulip_attempt(&command.owner, submitted_id)
            })
            .await?
        {
            return public_receipt(existing).ok_or(ZulipConnectError::LocalStorage);
        }
        let request = self
            .rest
            .external_account_create_request(
                &self.owner,
                &token,
                CREATE_PATH,
                &CreatePayload {
                    uuid: submitted_id,
                    provider: "zulip",
                    settings: CreateSettings {
                        server_url: input.server_url.as_str(),
                        email: &input.email,
                        api_key: &input.api_key,
                    },
                },
            )
            .map_err(|_| ZulipConnectError::Unsupported)?;
        drop(input);

        // После этой записи даже остановка процесса не разрешит отправку второго POST.
        let attempt = ZulipAttempt {
            submitted_id,
            stage: ZulipAttemptStage::Unknown,
            provider_id: None,
        };
        self.database(move |command, storage| storage.set_zulip_attempt(&command.owner, attempt))
            .await?;
        if let Err(error) = self.check_session() {
            self.discard_before_send(submitted_id).await?;
            return Err(error.into());
        }
        log::debug!("event=workspace_zulip_connection_sent op_id={submitted_id}");
        if let Ok(response) = request.send().await {
            if let Some(error) = terminal_rejection(response.status()) {
                self.database(move |command, storage| {
                    storage.discard_unapplied_zulip_attempt(&command.owner, submitted_id)
                })
                .await?;
                log::debug!("event=workspace_zulip_connection_rejected op_id={submitted_id}");
                return Err(error);
            }
            if response.status() == StatusCode::CREATED
                && let Ok(Some(body)) = read_bounded_body(response, MAX_BYTES).await
                && let Ok(provider_id) =
                    confirmed_provider(&body, &self.owner, self.generation, submitted_id)
            {
                return self.accept(attempt, provider_id).await;
            }
        }
        log::debug!("event=workspace_zulip_connection_uncertain op_id={submitted_id}");
        match self.reconcile(attempt).await {
            Ok(receipt) => Ok(receipt),
            Err(error @ (ZulipConnectError::Auth(_) | ZulipConnectError::LocalStorage)) => {
                Err(error)
            }
            Err(_) => public_receipt(attempt).ok_or(ZulipConnectError::LocalStorage),
        }
    }

    /// Проверяет право прочитать список до того, как команда сможет запустить импорт.
    async fn require_read_access(&self, token: &str) -> Result<(), ZulipConnectError> {
        let gate = self.reads.for_owner(&self.owner);
        let _read = gate.lock().await;
        self.check_session()?;
        let query = [
            ("provider", "zulip".to_owned()),
            ("page_limit", "1".to_owned()),
        ];
        let response = self
            .rest
            .bounded_page_response(&self.owner, token, CREATE_PATH, &query, MAX_BYTES)
            .await
            .map_err(|_| ZulipConnectError::Temporary)?;
        self.check_session()?;
        if let Some(error) = read_rejection(response.status) {
            return Err(error);
        }
        if matches!(
            response.status,
            StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED
        ) {
            return Err(ZulipConnectError::Unsupported);
        }
        let body = response.body.ok_or(ZulipConnectError::Temporary)?;
        let (accounts, _) = decode_page(
            &body,
            &self.owner,
            self.generation,
            None,
            response.pagination_marker,
        )
        .map_err(|_| ZulipConnectError::Temporary)?;
        if accounts.len() > 1 {
            return Err(ZulipConnectError::Temporary);
        }
        Ok(())
    }

    /// Снимает отметку своей попытки, если вызов отправки ещё точно не начался.
    async fn discard_before_send(&self, submitted_id: Uuid) -> Result<(), ZulipConnectError> {
        // Отозванный вход уже не пишет результат. Уборка касается только его UUID,
        // а допуск остаётся у задачи, чтобы новая команда дождалась окончания.
        let command = self.clone();
        tokio::task::spawn_blocking(move || {
            command
                .sync
                .storage()
                .discard_unapplied_zulip_attempt(&command.owner, submitted_id)
        })
        .await
        .map_err(|_| ZulipConnectError::LocalStorage)?
        .map_err(|_| ZulipConnectError::LocalStorage)
    }

    /// Фиксирует факт приёма Workspace и просит список прочитать более свежий снимок.
    async fn accept(
        &self,
        attempt: ZulipAttempt,
        provider_id: Option<Uuid>,
    ) -> Result<ZulipConnectReceipt, ZulipConnectError> {
        let accepted = ZulipAttempt {
            stage: ZulipAttemptStage::Accepted,
            provider_id: provider_id.or(attempt.provider_id),
            ..attempt
        };
        self.database(move |command, storage| {
            storage.set_zulip_attempt(&command.owner, accepted)?;
            command
                .sync
                .note_external_accounts_change(&command.owner, command.generation);
            Ok(())
        })
        .await?;
        log::debug!(
            "event=workspace_zulip_connection_accepted op_id={}",
            attempt.submitted_id
        );
        public_receipt(accepted).ok_or(ZulipConnectError::LocalStorage)
    }

    /// Проверяет точный UUID и, при известном провайдере, одну страницу после его замены.
    async fn reconcile(
        &self,
        attempt: ZulipAttempt,
    ) -> Result<ZulipConnectReceipt, ZulipConnectError> {
        let gate = self.reads.for_owner(&self.owner);
        let _read = gate.lock().await;
        let token = self.token().await?;
        let path = format!("{CREATE_PATH}{}", attempt.submitted_id);
        if let Ok(response) = self
            .rest
            .bounded_page_response(&self.owner, &token, &path, &[], MAX_BYTES)
            .await
        {
            self.check_session()?;
            if let Some(error) = read_rejection(response.status) {
                return Err(error);
            }
            if let Some(body) = response.body
                && let Ok(provider_id) =
                    confirmed_provider(&body, &self.owner, self.generation, attempt.submitted_id)
            {
                return self.accept(attempt, provider_id).await;
            }
            if response.status == StatusCode::NOT_FOUND
                && let Some(provider_id) = attempt.provider_id
            {
                self.observe_provider(&token, provider_id).await?;
            }
        }
        // Отсутствие UUID не отменяет приём команды: сервер мог перепривязать запись.
        self.check_session()?;
        public_receipt(attempt).ok_or(ZulipConnectError::LocalStorage)
    }

    /// Сверяет одну страницу провайдера и обновляет список без догадки о каноническом UUID.
    async fn observe_provider(
        &self,
        token: &str,
        provider_id: Uuid,
    ) -> Result<(), ZulipConnectError> {
        let query = [
            ("provider", "zulip".to_owned()),
            ("provider_uuid", provider_id.to_string()),
            ("page_limit", PAGE_LIMIT.to_string()),
            ("sort_key", "uuid".to_owned()),
            ("sort_dir", "asc".to_owned()),
        ];
        let Ok(response) = self
            .rest
            .bounded_page_response(&self.owner, token, CREATE_PATH, &query, MAX_BYTES)
            .await
        else {
            return Ok(());
        };
        if let Some(error) = read_rejection(response.status) {
            return Err(error);
        }
        if let Some(body) = response.body
            && decode_provider_page(
                &body,
                &self.owner,
                self.generation,
                None,
                response.pagination_marker,
                Some(provider_id),
            )
            .is_ok()
        {
            self.sync
                .auth()
                .with_active_generation(&self.owner, self.generation, || {
                    self.sync
                        .note_external_accounts_change(&self.owner, self.generation);
                })?;
        }
        Ok(())
    }
}

/// Отдаёт только информацию о состоявшейся или возможной отправке.
fn public_receipt(attempt: ZulipAttempt) -> Option<ZulipConnectReceipt> {
    let state = match attempt.stage {
        ZulipAttemptStage::Prepared => return None,
        ZulipAttemptStage::Unknown => ZulipConnectState::Unknown,
        ZulipAttemptStage::Accepted => ZulipConnectState::Accepted,
    };
    Some(ZulipConnectReceipt {
        submitted_id: attempt.submitted_id,
        state,
    })
}

/// Различает ответы об отказе и ответы, после которых запись могла состояться.
fn terminal_rejection(status: StatusCode) -> Option<ZulipConnectError> {
    match status {
        StatusCode::BAD_REQUEST | StatusCode::UNPROCESSABLE_ENTITY => {
            Some(ZulipConnectError::Rejected(status.as_u16()))
        }
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED => {
            Some(ZulipConnectError::Unsupported)
        }
        _ => read_rejection(status),
    }
}

/// Оставляет 404 для сверки и выделяет отказ в авторизации или отсутствие API.
fn read_rejection(status: StatusCode) -> Option<ZulipConnectError> {
    match status {
        StatusCode::UNAUTHORIZED => Some(ZulipConnectError::Unauthorized),
        StatusCode::FORBIDDEN => Some(ZulipConnectError::Forbidden),
        StatusCode::NOT_IMPLEMENTED => Some(ZulipConnectError::Unsupported),
        _ => None,
    }
}

/// Проверяет, что одиночный ответ сообщает о том же подключении Workspace.
fn confirmed_provider(
    body: &[u8],
    owner: &OwnerContext,
    generation: SessionGeneration,
    submitted_id: Uuid,
) -> Result<Option<Uuid>, SourceError> {
    let row: WireAccount =
        serde_json::from_slice(body).map_err(|_| SourceError::InvalidResponse)?;
    let provider_id = row.provider_uuid.filter(|id| !id.is_nil());
    if row.into_public(owner, generation)?.id != submitted_id {
        return Err(SourceError::InvalidResponse);
    }
    Ok(provider_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Проверяет адрес, пустые поля и отделение ключа от URI запроса.
    #[test]
    fn rejects_invalid_credentials_before_starting_a_zulip_command() {
        let input = |address: &str, email: &str, key: &str| {
            ConnectZulip::new(address.to_owned(), email.to_owned(), key.to_owned())
        };
        assert!(
            input(
                "https://zulip.example/team",
                "test@example.com",
                "sample-key"
            )
            .is_ok()
        );
        for address in [
            "http://zulip.example",
            "https://user:pw@zulip.example",
            "https://zulip.example/?key=something",
            "https://zulip.example/#secret",
        ] {
            assert!(matches!(
                input(address, "test@example.com", "sample-key"),
                Err(ZulipConnectError::InvalidInput)
            ));
        }
        assert!(matches!(
            input("https://zulip.example", "invalid", "sample-key"),
            Err(ZulipConnectError::InvalidInput)
        ));
        assert!(matches!(
            input("https://zulip.example", "test@example.com", ""),
            Err(ZulipConnectError::InvalidInput)
        ));
    }

    /// Оставляет конфликт, тайм-аут и ошибки сервера для сверки по UUID.
    #[test]
    fn ambiguous_zulip_responses_never_release_the_attempt() {
        for status in [
            StatusCode::REQUEST_TIMEOUT,
            StatusCode::CONFLICT,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::INTERNAL_SERVER_ERROR,
            StatusCode::BAD_GATEWAY,
        ] {
            assert!(terminal_rejection(status).is_none());
        }
        assert!(read_rejection(StatusCode::NOT_FOUND).is_none());
        assert!(matches!(
            terminal_rejection(StatusCode::BAD_REQUEST),
            Some(ZulipConnectError::Rejected(400))
        ));
        assert!(matches!(
            terminal_rejection(StatusCode::FORBIDDEN),
            Some(ZulipConnectError::Forbidden)
        ));
    }
}

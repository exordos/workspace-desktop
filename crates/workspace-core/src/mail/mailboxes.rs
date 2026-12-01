//! Подключает почтовые ящики, меняет их пароль и отключает синхронизацию.
//! Сначала описывает настройки, затем команды и правила подтверждения результата.

use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::context::{OwnerContext, SessionGeneration};

use super::{
    MAILBOXES_PATH, MailClient, MailError, Mailbox,
    wire::{MailboxIdentityRow, MailboxRow},
};

const PROVIDER: &str = "imap_smtp";

/// Параметры подключения к отдельному серверу отправки или приёма почты.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MailboxEndpoint {
    pub host: String,    // Имя или IP-адрес сервера, без схемы и пути.
    pub port: u16,       // Порт от 1 до 65535.
    pub tls: MailboxTls, // Момент установки защищённого соединения.
}

/// Способ запуска шифрования при подключении к почтовому серверу.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MailboxTls {
    Implicit, // TLS с первого пакета.
    StartTls, // Переход на TLS по команде до передачи пароля.
}

/// Данные команды подключения, включая временный пароль.
pub struct ConnectMailbox {
    pub id: Uuid,                 // Один UUID на исходную попытку и её повторы.
    pub email: String,            // Почтовый адрес ящика, который увидит получатель.
    pub username: Option<String>, // Логин на сервере. None означает тот же адрес.
    pub password: String,         // Пароль почты или приложения, только для запроса.
    pub imap: MailboxEndpoint,    // Параметры получения писем.
    pub smtp: MailboxEndpoint,    // Параметры отправки писем.
}

/// Несекретные данные, достаточные для проверки результата создания по UUID.
#[derive(Clone, Copy, Debug)]
pub struct MailboxConnection<'a> {
    pub id: Uuid,                  // UUID исходной попытки создания.
    pub email: &'a str,            // Почтовый адрес, переданный при создании.
    pub username: Option<&'a str>, // Логин. None означает тот же адрес.
    pub imap: &'a MailboxEndpoint, // Настройки первоначального приёма писем.
    pub smtp: &'a MailboxEndpoint, // Настройки первоначальной отправки писем.
}

/// Тело создания внешнего подключения по формату Workspace API.
#[derive(Serialize)]
struct MailboxPost<'a> {
    uuid: Uuid,                        // UUID, по которому можно проверить исход запроса.
    provider: &'static str,            // Значение imap_smtp для подключения почты.
    settings: MailboxPostSettings<'a>, // Параметры сервера и временный пароль.
}

/// Настройки нового подключения, которые Core передаёт бэкенду.
#[derive(Serialize)]
struct MailboxPostSettings<'a> {
    email: &'a str, // Почтовый адрес отправителя.
    #[serde(skip_serializing_if = "Option::is_none")]
    username: Option<&'a str>, // Если поле опущено, сервер использует адрес.
    password: &'a str, // Секрет только для отправки в Workspace API.
    imap: &'a MailboxEndpoint, // Сервер получения писем.
    smtp: &'a MailboxEndpoint, // Сервер отправки писем.
}

/// Тело обновления почтового подключения.
#[derive(Serialize)]
struct MailboxPut<'a> {
    disabled: bool, // Остановить синхронизацию или разрешить её с новым паролем.
    #[serde(skip_serializing_if = "Option::is_none")]
    settings: Option<MailboxPassword<'a>>, // None при отключении ящика.
}

/// Единственное поле настроек при смене пароля.
#[derive(Serialize)]
struct MailboxPassword<'a> {
    password: &'a str, // Новый пароль почты или приложения для одного запроса.
}

/// Ответ создания или сверки. Дополнительные поля нужны только для сравнения команды.
#[derive(Deserialize)]
struct MailboxConnectionRow {
    #[serde(flatten)]
    identity: MailboxIdentityRow, // Общие поля подтверждённого подключения.
    settings: Option<MailboxConnectionSettings>, // Публичные настройки без пароля.
}

/// Читает только настройки, по которым сверяется результат подключения.
#[derive(Deserialize)]
struct MailboxConnectionSettings {
    email: Option<String>,         // Почтовый адрес ресурса, если указан.
    username: Option<String>,      // Имя пользователя или None для логина по адресу.
    imap: Option<MailboxEndpoint>, // Параметры получения писем.
    smtp: Option<MailboxEndpoint>, // Параметры отправки писем.
}

impl MailboxConnectionRow {
    /// Проверяет владельца, UUID и несекретные параметры принятой команды.
    fn confirm(
        self,
        owner: &OwnerContext,
        connection: MailboxConnection<'_>,
    ) -> Result<Mailbox, MailError> {
        self.identity.check_id(connection.id)?;
        let matches = self
            .settings
            .as_ref()
            .is_some_and(|settings| settings.matches(connection));
        let mailbox = self
            .identity
            .into_mailbox(owner, self.settings.and_then(|settings| settings.email))?
            .ok_or(MailError::Conflict)?;
        if !matches || mailbox.provider != PROVIDER {
            return Err(MailError::Conflict);
        }
        Ok(mailbox)
    }
}

impl MailboxConnectionSettings {
    /// Сверяет поля, по которым сервер может подтвердить создание.
    fn matches(&self, connection: MailboxConnection<'_>) -> bool {
        let username = self.username.as_deref().or(self.email.as_deref());
        let expected_username = connection.username.unwrap_or(connection.email);
        self.email.as_deref() == Some(connection.email)
            && username == Some(expected_username)
            && self.imap.as_ref() == Some(connection.imap)
            && self.smtp.as_ref() == Some(connection.smtp)
    }
}

impl MailClient {
    /// Читает карточку почтового ящика по UUID в текущем поколении сессии.
    pub async fn get_mailbox(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<Mailbox, MailError> {
        if id.is_nil() {
            return Err(MailError::Validation);
        }
        self.get(
            owner,
            generation,
            &mailbox_path(id),
            &[],
            |row: MailboxRow, _| async move { row.into_requested_mailbox(owner, id) },
        )
        .await
    }

    /// Создаёт подключение и после неопределённого ответа сверяет его по тому же UUID.
    pub async fn connect_mailbox(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        request: &ConnectMailbox,
    ) -> Result<Mailbox, MailError> {
        request.validate()?;
        let connection = request.connection();
        let _guard = self.pending_writes.mailbox(owner, generation, request.id)?;
        match self
            .confirm_mailbox_connection(owner, generation, connection)
            .await
        {
            Ok(existing) => return Ok(existing),
            Err(MailError::NotFound) => {}
            Err(error) => return Err(error),
        }
        let body = MailboxPost {
            uuid: request.id,
            provider: PROVIDER,
            settings: MailboxPostSettings {
                email: &request.email,
                username: request.username.as_deref(),
                password: &request.password,
                imap: &request.imap,
                smtp: &request.smtp,
            },
        };
        let uncertainty = match self
            .write_response::<MailboxConnectionRow, _>(
                owner,
                generation,
                Method::POST,
                MAILBOXES_PATH,
                StatusCode::CREATED,
                Some(&body),
            )
            .await
        {
            Ok(Some(row)) => {
                if let Ok(mailbox) = row.confirm(owner, connection) {
                    return Ok(self
                        .auth
                        .with_active_generation(owner, generation, || mailbox)?);
                }
                MailError::UnknownWrite
            }
            Ok(None) => MailError::UnknownWrite,
            Err(error @ (MailError::Conflict | MailError::UnknownWrite)) => error,
            Err(error) => return Err(error),
        };
        // Запись уже могла примениться. Сначала читаем по известному UUID.
        match self
            .confirm_mailbox_connection(owner, generation, connection)
            .await
        {
            Ok(mailbox) => Ok(mailbox),
            Err(error @ (MailError::Conflict | MailError::Auth(_))) => Err(error),
            Err(MailError::NotFound) => Err(uncertainty),
            Err(_) => Err(MailError::UnknownWrite),
        }
    }

    /// Обновляет пароль и разрешает синхронизацию, в том числе у отключённого ящика.
    pub async fn update_mailbox_password(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        password: &str,
    ) -> Result<Mailbox, MailError> {
        if !valid_credential(password, 1024) {
            return Err(MailError::Validation);
        }
        let _guard = self.pending_writes.mailbox(owner, generation, id)?;
        self.get_writable_mailbox(owner, generation, id).await?;
        let body = MailboxPut {
            disabled: false,
            settings: Some(MailboxPassword { password }),
        };
        // В карточке нет пароля. Чтение не подтверждает, что сервер применил именно его.
        self.put_mailbox(owner, generation, id, &body).await
    }

    /// Останавливает синхронизацию. После потери ответа сверяет флаг отключения.
    pub async fn disable_mailbox(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<Mailbox, MailError> {
        let _guard = self.pending_writes.mailbox(owner, generation, id)?;
        let mailbox = self.get_writable_mailbox(owner, generation, id).await?;
        if mailbox.disabled {
            return Ok(mailbox);
        }
        let body = MailboxPut {
            disabled: true,
            settings: None,
        };
        match self.put_mailbox(owner, generation, id, &body).await {
            Err(MailError::UnknownWrite) => {
                match self.get_writable_mailbox(owner, generation, id).await {
                    Ok(mailbox) if mailbox.disabled => Ok(mailbox),
                    Err(error @ MailError::Auth(_)) => Err(error),
                    _ => Err(MailError::UnknownWrite),
                }
            }
            result => result,
        }
    }

    /// Подтверждает наличие ранее созданного подключения с ожидаемыми настройками без пароля.
    pub async fn confirm_mailbox_connection(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        connection: MailboxConnection<'_>,
    ) -> Result<Mailbox, MailError> {
        if connection.id.is_nil() {
            return Err(MailError::Validation);
        }
        self.get(
            owner,
            generation,
            &mailbox_path(connection.id),
            &[],
            |row: MailboxConnectionRow, _| async move { row.confirm(owner, connection) },
        )
        .await
    }

    /// Проверяет, что команда записи относится к поддерживаемому почтовому провайдеру.
    async fn get_writable_mailbox(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
    ) -> Result<Mailbox, MailError> {
        let mailbox = self.get_mailbox(owner, generation, id).await?;
        if mailbox.provider != PROVIDER {
            return Err(MailError::Validation);
        }
        Ok(mailbox)
    }

    /// Меняет параметры и требует подтверждения UUID, владельца и флага отключения.
    async fn put_mailbox(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        id: Uuid,
        body: &MailboxPut<'_>,
    ) -> Result<Mailbox, MailError> {
        let response = self
            .write_response::<MailboxRow, _>(
                owner,
                generation,
                Method::PUT,
                &mailbox_path(id),
                StatusCode::OK,
                Some(body),
            )
            .await?;
        let confirmed = response
            .and_then(|row| row.into_requested_mailbox(owner, id).ok())
            .filter(|mailbox| mailbox.provider == PROVIDER && mailbox.disabled == body.disabled)
            .ok_or(MailError::UnknownWrite);
        self.auth
            .with_active_generation(owner, generation, || confirmed)?
    }
}

impl ConnectMailbox {
    /// Возвращает данные, по которым можно проверить попытку без её пароля.
    pub fn connection(&self) -> MailboxConnection<'_> {
        MailboxConnection {
            id: self.id,
            email: &self.email,
            username: self.username.as_deref(),
            imap: &self.imap,
            smtp: &self.smtp,
        }
    }

    /// Проверяет требования IMAP/SMTP к адресу, параметрам серверов и учётным данным.
    fn validate(&self) -> Result<(), MailError> {
        let address = self.email.as_str();
        if self.id.is_nil()
            || !valid_credential(address, 320)
            || !address.split_once('@').is_some_and(|(local, domain)| {
                !local.is_empty() && !domain.is_empty() && !domain.contains('@')
            })
            || address
                .bytes()
                .any(|byte| matches!(byte, b' ' | b'<' | b'>' | b',' | b';' | b'\\'))
            || self
                .username
                .as_deref()
                .is_some_and(|value| !valid_credential(value, 512))
            || !valid_credential(&self.password, 1024)
            || !self.imap.valid()
            || !self.smtp.valid()
        {
            return Err(MailError::Validation);
        }
        Ok(())
    }
}

impl MailboxEndpoint {
    /// Проверяет формат хоста и порта. IP-адреса проверяет сам бэкенд перед соединением.
    fn valid(&self) -> bool {
        !self.host.is_empty()
            && self.host.chars().count() <= 253
            && !self.host.chars().any(|character| {
                character.is_ascii_control()
                    || character.is_whitespace()
                    || "/@%?#\\".contains(character)
            })
            && self.port != 0
    }
}

/// Проверяет допустимые для сервера размеры и символы без изменения исходной строки.
fn valid_credential(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.len() <= max_bytes
        && value
            .bytes()
            .all(|byte| byte.is_ascii() && !byte.is_ascii_control())
}

/// Собирает путь карточки из фиксированного маршрута и UUID подключения.
fn mailbox_path(id: Uuid) -> String {
    format!("{MAILBOXES_PATH}{id}")
}

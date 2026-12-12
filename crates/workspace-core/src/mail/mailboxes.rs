//! Создаёт подключения почты и проверяет результат по UUID.
//! Сначала описывает настройки, затем команды создания и сверки.

use reqwest::{Method, StatusCode};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use zeroize::Zeroize;

use crate::context::{OwnerContext, SessionGeneration};

use super::{MAILBOXES_PATH, MailClient, MailError, Mailbox, wire::MailboxIdentityRow};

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

impl Drop for ConnectMailbox {
    /// Стирает пароль из буфера команды после завершения запроса.
    fn drop(&mut self) {
        self.password.zeroize();
    }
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
        match self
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
            }
            Ok(None) | Err(MailError::Conflict | MailError::UnknownWrite) => {}
            Err(error) => return Err(error),
        }
        // Запись уже могла примениться. HTTP 409 сам по себе не подтверждает, чья запись заняла UUID.
        match self
            .confirm_mailbox_connection(owner, generation, connection)
            .await
        {
            Ok(mailbox) => Ok(mailbox),
            Err(error @ (MailError::Conflict | MailError::Auth(_))) => Err(error),
            Err(_) => Err(MailError::UnknownWrite),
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

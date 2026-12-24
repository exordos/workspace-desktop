//! Передаёт Android настройки IMAP/SMTP, сверку попытки и список ящиков Core.

use workspace_core::{
    context::SessionGeneration,
    mail::{
        ConnectMailbox, Mailbox, MailboxConnection, MailboxEndpoint, MailboxStatus, MailboxTls,
    },
};
use zeroize::Zeroizing;

use crate::{
    profile::WorkspaceProfile,
    sections::{SectionReadError, SectionWriteError, parse_resource},
    session::OwnerContext,
};

/// Способ перехода к защищённому соединению с почтовым сервером.
#[derive(Clone, Copy, uniffi::Enum)]
pub enum MailConnectionTls {
    Implicit, // TLS с первого пакета.
    StartTls, // TLS по команде до передачи пароля.
}

/// Настройки одного сервера почты для передачи в Core.
#[derive(uniffi::Record)]
pub struct MailConnectionEndpoint {
    pub host: String,           // Имя сервера без схемы и пути.
    pub port: u16,              // Порт TCP от 1 до 65535.
    pub tls: MailConnectionTls, // Способ установки TLS.
}

impl From<MailConnectionEndpoint> for MailboxEndpoint {
    /// Переносит настройки в формат MailClient.
    fn from(endpoint: MailConnectionEndpoint) -> Self {
        Self {
            host: endpoint.host,
            port: endpoint.port,
            tls: match endpoint.tls {
                MailConnectionTls::Implicit => MailboxTls::Implicit,
                MailConnectionTls::StartTls => MailboxTls::StartTls,
            },
        }
    }
}

/// Параметры, которые Android может удержать между созданием и сверкой.
#[derive(uniffi::Record)]
pub struct MailConnectionAttempt {
    pub id: String,                   // UUID создания и всех сверок этой попытки.
    pub email: String,                // Адрес внешнего ящика.
    pub username: Option<String>,     // Логин. None означает тот же адрес.
    pub imap: MailConnectionEndpoint, // Сервер получения писем.
    pub smtp: MailConnectionEndpoint, // Сервер отправки писем.
}

/// Серверное состояние синхронизации, которое видно на экране папок.
#[derive(Clone, Copy, Debug, Eq, PartialEq, uniffi::Enum)]
pub enum MailboxConnectionStatus {
    New,     // Сервер ещё не начал обработку подключения.
    Syncing, // Сервер синхронизирует ящик.
    Active,  // Ящик подключён.
    Error,   // Сервер сообщил об ошибке подключения.
    Unknown, // Сервер вернул неизвестное состояние.
}

/// Публичные поля ящика, доступного текущему входу.
#[derive(Debug, Eq, PartialEq, uniffi::Record)]
pub struct MailMailboxEntry {
    pub mailbox_id: String,              // UUID внешнего ящика.
    pub address: Option<String>,         // Адрес, если его вернул сервер.
    pub status: MailboxConnectionStatus, // Состояние синхронизации.
    pub disabled: bool,                  // True для отключённого ящика.
}

impl From<Mailbox> for MailMailboxEntry {
    /// Оставляет поля каталога и не передаёт серверное описание ошибки.
    fn from(mailbox: Mailbox) -> Self {
        let status = match mailbox.status {
            MailboxStatus::New => MailboxConnectionStatus::New,
            MailboxStatus::Syncing => MailboxConnectionStatus::Syncing,
            MailboxStatus::Active => MailboxConnectionStatus::Active,
            MailboxStatus::Error => MailboxConnectionStatus::Error,
            MailboxStatus::Unknown => MailboxConnectionStatus::Unknown,
        };
        Self {
            mailbox_id: mailbox.id.to_string(),
            address: mailbox.address,
            status,
            disabled: mailbox.disabled,
        }
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Читает ящики, доступные текущему владельцу, и их серверное состояние.
    pub async fn load_mail_mailboxes(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<MailMailboxEntry>, SectionReadError> {
        let services = self.services()?;
        let rows = services
            .mail
            .list_mailboxes(&owner.into(), SessionGeneration(generation))
            .await?;
        self.services()?;
        Ok(rows.into_iter().map(MailMailboxEntry::from).collect())
    }

    /// Передаёт пароль только операции создания с проверкой результата в Core.
    pub async fn connect_mail_mailbox(
        &self,
        owner: OwnerContext,
        generation: u64,
        attempt: MailConnectionAttempt,
        password: String,
    ) -> Result<MailMailboxEntry, SectionWriteError> {
        let mut password = Zeroizing::new(password);
        let services = self.services()?;
        let request = ConnectMailbox {
            id: parse_resource(&attempt.id)?,
            email: attempt.email,
            username: attempt.username,
            password: std::mem::take(&mut *password),
            imap: attempt.imap.into(),
            smtp: attempt.smtp.into(),
        };
        let row = services
            .mail
            .connect_mailbox(&owner.into(), SessionGeneration(generation), &request)
            .await?;
        self.services()?;
        Ok(row.into())
    }

    /// Сверяет исходную попытку по UUID и настройкам без повторной передачи пароля.
    pub async fn confirm_mail_mailbox_connection(
        &self,
        owner: OwnerContext,
        generation: u64,
        attempt: MailConnectionAttempt,
    ) -> Result<MailMailboxEntry, SectionWriteError> {
        let services = self.services()?;
        let imap = attempt.imap.into();
        let smtp = attempt.smtp.into();
        let connection = MailboxConnection {
            id: parse_resource(&attempt.id)?,
            email: &attempt.email,
            username: attempt.username.as_deref(),
            imap: &imap,
            smtp: &smtp,
        };
        let row = services
            .mail
            .confirm_mailbox_connection(&owner.into(), SessionGeneration(generation), connection)
            .await?;
        self.services()?;
        Ok(row.into())
    }
}

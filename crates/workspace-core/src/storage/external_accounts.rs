//! Хранит одну попытку подключения Zulip для владельца рабочего профиля.
//! Сохраняет только служебные идентификаторы и стадию, чтобы не повторить отправку после сбоя.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use super::{Storage, StorageError};
use crate::context::OwnerContext;

/// Стадия определяет, могла ли уже уйти команда создания.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(i64)]
pub(crate) enum ZulipAttemptStage {
    Prepared = 0, // Сохранён UUID, отправку ещё можно заменить.
    Unknown = 1,  // Команда могла уйти, нужен серверный ответ или сверка.
    Accepted = 2, // Workspace подтвердил запись подключения.
}

/// Несекретные данные, необходимые для сверки команды после перезапуска.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct ZulipAttempt {
    pub submitted_id: Uuid,        // UUID, который клиент передал Workspace.
    pub stage: ZulipAttemptStage,  // Известная клиенту стадия отправки.
    pub provider_id: Option<Uuid>, // Идентификатор провайдера из подтверждённого ответа.
}

/// Добавляет таблицу к новым и существующим профилям.
pub(super) fn initialize(connection: &Connection) -> Result<(), StorageError> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS messenger_zulip_attempts (
            account_id TEXT NOT NULL, server TEXT NOT NULL, organization_id TEXT NOT NULL,
            project_id TEXT NOT NULL, user_id TEXT NOT NULL, submitted_id TEXT NOT NULL,
            stage INTEGER NOT NULL CHECK (stage BETWEEN 0 AND 2), provider_id TEXT,
            PRIMARY KEY (account_id, server, organization_id, project_id, user_id)
        );",
    )?;
    Ok(())
}

impl Storage {
    /// Читает последнюю попытку указанного пользователя и проекта.
    pub(crate) fn zulip_attempt(
        &self,
        owner: &OwnerContext,
    ) -> Result<Option<ZulipAttempt>, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        read(&connection, owner)
    }

    /// Сохраняет UUID до начала отправки или возвращает ещё не разрешённую попытку.
    pub(crate) fn prepare_zulip_attempt(
        &self,
        owner: &OwnerContext,
        submitted_id: Uuid,
    ) -> Result<Option<ZulipAttempt>, StorageError> {
        let mut connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if let Some(attempt) = read(&transaction, owner)?
            && attempt.stage == ZulipAttemptStage::Unknown
        {
            return Ok(Some(attempt));
        }
        transaction.execute(
            "INSERT INTO messenger_zulip_attempts
                (account_id, server, organization_id, project_id, user_id, submitted_id, stage)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (account_id, server, organization_id, project_id, user_id)
             DO UPDATE SET submitted_id = excluded.submitted_id, stage = excluded.stage, provider_id = NULL",
            params![
                owner.account_id.0, owner.server, owner.organization_id, owner.project_id,
                owner.user_id, submitted_id.to_string(), ZulipAttemptStage::Prepared as i64,
            ],
        )?;
        transaction.commit()?;
        Ok(None)
    }

    /// Продвигает только текущую попытку и сохраняет идентификатор подтверждённого провайдера.
    pub(crate) fn set_zulip_attempt(
        &self,
        owner: &OwnerContext,
        attempt: ZulipAttempt,
    ) -> Result<(), StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let updated = connection.execute(
            "UPDATE messenger_zulip_attempts
             SET stage = ?7, provider_id = COALESCE(?8, provider_id)
             WHERE account_id = ?1 AND server = ?2 AND organization_id = ?3
               AND project_id = ?4 AND user_id = ?5 AND submitted_id = ?6 AND stage <= ?7",
            params![
                owner.account_id.0,
                owner.server,
                owner.organization_id,
                owner.project_id,
                owner.user_id,
                attempt.submitted_id.to_string(),
                attempt.stage as i64,
                attempt.provider_id.map(|uuid| uuid.to_string()),
            ],
        )?;
        if updated != 1 {
            return Err(StorageError::InvalidZulipAttempt);
        }
        Ok(())
    }

    /// Убирает известную неисполненную команду только при совпадении UUID и стадии.
    pub(crate) fn discard_unapplied_zulip_attempt(
        &self,
        owner: &OwnerContext,
        submitted_id: Uuid,
    ) -> Result<(), StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        connection.execute(
            "DELETE FROM messenger_zulip_attempts
             WHERE account_id = ?1 AND server = ?2 AND organization_id = ?3
               AND project_id = ?4 AND user_id = ?5 AND submitted_id = ?6 AND stage = ?7",
            params![
                owner.account_id.0,
                owner.server,
                owner.organization_id,
                owner.project_id,
                owner.user_id,
                submitted_id.to_string(),
                ZulipAttemptStage::Unknown as i64,
            ],
        )?;
        Ok(())
    }
}

/// Читает одну запись, проверяя сохранённую стадию и оба идентификатора.
fn read(
    connection: &Connection,
    owner: &OwnerContext,
) -> Result<Option<ZulipAttempt>, StorageError> {
    let row = connection.query_row(
        "SELECT submitted_id, stage, provider_id FROM messenger_zulip_attempts
         WHERE account_id = ?1 AND server = ?2 AND organization_id = ?3 AND project_id = ?4 AND user_id = ?5",
        params![owner.account_id.0, owner.server, owner.organization_id, owner.project_id, owner.user_id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?, row.get::<_, Option<String>>(2)?)),
    ).optional()?;
    row.map(|(submitted_id, stage, provider_id)| {
        let stage = match stage {
            0 => ZulipAttemptStage::Prepared,
            1 => ZulipAttemptStage::Unknown,
            2 => ZulipAttemptStage::Accepted,
            _ => return Err(StorageError::InvalidZulipAttempt),
        };
        Ok(ZulipAttempt {
            submitted_id: parse_id(&submitted_id)?,
            stage,
            provider_id: provider_id.as_deref().map(parse_id).transpose()?,
        })
    })
    .transpose()
}

/// Отклоняет нулевой или повреждённый UUID из локальной записи.
fn parse_id(raw: &str) -> Result<Uuid, StorageError> {
    Uuid::parse_str(raw)
        .ok()
        .filter(|id| !id.is_nil())
        .ok_or(StorageError::InvalidZulipAttempt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::context::AccountId;

    /// Возвращает владельца для проверки отдельных областей в одном SQLite-профиле.
    fn owner(project: &str) -> OwnerContext {
        OwnerContext {
            account_id: AccountId("account".into()),
            server: "https://workspace.example".into(),
            organization_id: "org".into(),
            project_id: project.into(),
            user_id: "user".into(),
        }
    }

    /// Разрешает заменить подготовку и подтверждённый запрос, сохраняя неизвестный исход на диске.
    #[test]
    fn attempt_survives_reopen_without_allowing_a_second_dispatch() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("attempt.sqlite3");
        let a = owner("first");
        let b = owner("second");
        let first = Uuid::from_u128(1);
        let second = Uuid::from_u128(2);
        let store = Storage::open(&path).unwrap();
        assert_eq!(store.prepare_zulip_attempt(&a, first).unwrap(), None);
        assert_eq!(store.prepare_zulip_attempt(&a, second).unwrap(), None);
        let uncertain = ZulipAttempt {
            submitted_id: second,
            stage: ZulipAttemptStage::Unknown,
            provider_id: None,
        };
        store.set_zulip_attempt(&a, uncertain).unwrap();
        drop(store);

        let store = Storage::open(&path).unwrap();
        assert_eq!(store.zulip_attempt(&b).unwrap(), None);
        assert_eq!(
            store.prepare_zulip_attempt(&a, first).unwrap(),
            Some(uncertain)
        );
        assert_eq!(store.prepare_zulip_attempt(&b, first).unwrap(), None);
        store.discard_unapplied_zulip_attempt(&a, first).unwrap();
        assert_eq!(store.zulip_attempt(&a).unwrap(), Some(uncertain));
        let accepted = ZulipAttempt {
            stage: ZulipAttemptStage::Accepted,
            provider_id: Some(first),
            ..uncertain
        };
        store.set_zulip_attempt(&a, accepted).unwrap();
        assert_eq!(store.zulip_attempt(&a).unwrap(), Some(accepted));
        assert_eq!(store.prepare_zulip_attempt(&a, first).unwrap(), None);
        assert!(store.set_zulip_attempt(&a, uncertain).is_err());
    }

    /// Снимает отметку после отмены между её фиксацией и отправкой, только в исходном проекте.
    #[test]
    fn proven_pre_send_abort_clears_only_the_matching_unknown_record() {
        let store = Storage::in_memory().unwrap();
        let a = owner("first");
        let b = owner("second");
        let submitted_id = Uuid::from_u128(1);
        let next_id = Uuid::from_u128(2);
        let not_sent = ZulipAttempt {
            submitted_id,
            stage: ZulipAttemptStage::Unknown,
            provider_id: None,
        };
        for owner in [&a, &b] {
            store.prepare_zulip_attempt(owner, submitted_id).unwrap();
            store.set_zulip_attempt(owner, not_sent).unwrap();
        }
        store.discard_unapplied_zulip_attempt(&a, next_id).unwrap();
        assert_eq!(store.zulip_attempt(&a).unwrap(), Some(not_sent));
        store
            .discard_unapplied_zulip_attempt(&a, submitted_id)
            .unwrap();
        assert_eq!(store.zulip_attempt(&a).unwrap(), None);
        assert_eq!(store.zulip_attempt(&b).unwrap(), Some(not_sent));
        assert_eq!(store.prepare_zulip_attempt(&a, next_id).unwrap(), None);
    }
}

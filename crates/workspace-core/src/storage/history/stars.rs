//! Хранит личную отметку отдельно от тела сообщения.
//! Ревизии упорядочивают снимки, события журнала и квитанции действий.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use super::{advance, history_message, message_revision, owner_params, read_state};
use crate::{
    context::OwnerContext,
    messenger::message_actions::MessageTarget,
    storage::{HistoryChange, Storage, StorageError},
};

/// Позиция локальной истории до начала сетевого запроса.
#[derive(Clone, Copy)]
pub(crate) struct HistoryStarFence {
    generation: i64, // Меняется при сбросе журнала или отзыве доступа.
    revision: i64,   // Последняя локальная ревизия перед запросом.
}

/// Результат сравнения квитанции с уже принятой отметкой.
pub(crate) enum StarConfirmation {
    Applied,   // Флаг сохранён, список может перечитать результат.
    Reconcile, // Получено противоречащее событие. Нужен свежий серверный снимок.
    Stale,     // Строка или поколение больше не действуют.
}

/// Добавляет таблицу к новому или существующему профилю.
pub(super) fn init(connection: &Connection) -> Result<(), StorageError> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS history_star_flags (
            account_id TEXT NOT NULL, server TEXT NOT NULL, organization_id TEXT NOT NULL,
            project_id TEXT NOT NULL, user_id TEXT NOT NULL, message_id TEXT NOT NULL,
            star_stream TEXT NOT NULL, star_topic TEXT NOT NULL, is_starred INTEGER NOT NULL,
            star_revision INTEGER NOT NULL, star_effect_revision INTEGER NOT NULL,
            PRIMARY KEY (account_id, server, organization_id, project_id, user_id, message_id)
        );",
    )?;
    Ok(())
}

/// Сохраняет признак. У снимка страницы есть граница, полученная до его загрузки.
pub(super) fn write_star(
    connection: &Connection,
    owner: &OwnerContext,
    target: MessageTarget,
    starred: bool,
    revision: i64,
    before: Option<i64>,
) -> Result<(), StorageError> {
    connection.execute(
        "INSERT INTO history_star_flags VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, COALESCE(?11, ?10))
         ON CONFLICT (account_id, server, organization_id, project_id, user_id, message_id)
         DO UPDATE SET star_stream = excluded.star_stream, star_topic = excluded.star_topic,
            is_starred = excluded.is_starred, star_revision = excluded.star_revision,
            star_effect_revision = CASE WHEN ?11 IS NULL THEN excluded.star_revision
                                    ELSE history_star_flags.star_effect_revision END
         WHERE ?11 IS NULL OR history_star_flags.star_revision <= ?11",
        params![owner.account_id.0, owner.server, owner.organization_id, owner.project_id, owner.user_id,
            target.message_id.to_string(), target.scope.stream_id.to_string(), target.topic_id.to_string(),
            starred, revision, before],
    )?;
    Ok(())
}

/// Читает последний флаг и ревизию подтверждения или события для точного размещения.
fn star_state(
    connection: &Connection,
    owner: &OwnerContext,
    target: MessageTarget,
) -> Result<Option<(bool, i64)>, StorageError> {
    Ok(connection
        .query_row(
            "SELECT is_starred, star_effect_revision FROM history_star_flags
         WHERE account_id = ?1 AND server = ?2 AND organization_id = ?3 AND project_id = ?4
           AND user_id = ?5 AND message_id = ?6 AND star_stream = ?7 AND star_topic = ?8",
            params![
                owner.account_id.0,
                owner.server,
                owner.organization_id,
                owner.project_id,
                owner.user_id,
                target.message_id.to_string(),
                target.scope.stream_id.to_string(),
                target.topic_id.to_string()
            ],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

/// Сохраняет признак из нового события, даже если исходник пока не открыт.
pub(in crate::storage) fn apply_star_event(
    connection: &Connection,
    owner: &OwnerContext,
    target: MessageTarget,
    starred: bool,
) -> Result<bool, StorageError> {
    if message_revision(connection, owner, &target.message_id.to_string())?.deleted {
        return Ok(false);
    }
    let previous = star_state(connection, owner, target)?;
    let revision = advance(connection, owner, false)?;
    write_star(connection, owner, target, starred, revision, None)?;
    Ok(previous.is_none_or(|(value, _)| value != starred))
}

/// Удаляет флаг при удалении точного размещения или отзыве доступа к области.
pub(in crate::storage) fn forget_star(
    connection: &Connection,
    owner: &OwnerContext,
    change: &HistoryChange,
) -> Result<(), StorageError> {
    let (id, stream, topic) = match change {
        HistoryChange::Edit { .. } => return Ok(()),
        HistoryChange::RemoveMessage(id) => (Some(id), None, None),
        HistoryChange::RemoveStream(stream) => (None, Some(stream), None),
        HistoryChange::RemoveTopic(scope) => (None, Some(&scope.stream_id), Some(&scope.topic_id)),
    };
    connection.execute(
        "DELETE FROM history_star_flags WHERE account_id = ?1 AND server = ?2 AND organization_id = ?3
           AND project_id = ?4 AND user_id = ?5 AND (?6 IS NULL OR message_id = ?6)
           AND (?7 IS NULL OR star_stream = ?7) AND (?8 IS NULL OR star_topic = ?8)",
        params![owner.account_id.0, owner.server, owner.organization_id, owner.project_id, owner.user_id,
            id, stream, topic],
    )?;
    Ok(())
}

/// Сбрасывает признаки вместе с журналом того же владельца.
pub(super) fn reset_star(
    connection: &Connection,
    owner: &OwnerContext,
) -> Result<(), StorageError> {
    connection.execute(
        "DELETE FROM history_star_flags WHERE account_id = ?1 AND server = ?2
         AND organization_id = ?3 AND project_id = ?4 AND user_id = ?5",
        owner_params(owner),
    )?;
    Ok(())
}

/// Проверяет, что подтверждённая строка всё ещё находится по исходному адресу.
fn contains(
    connection: &Connection,
    owner: &OwnerContext,
    target: MessageTarget,
) -> Result<bool, StorageError> {
    Ok(
        history_message(connection, owner, target.message_id)?.is_some_and(|row| {
            row.stream_id == target.scope.stream_id && row.topic_id == target.topic_id
        }),
    )
}

impl Storage {
    /// Снимает позицию перед запросом только для подтверждённой локальной строки.
    pub(crate) fn prepare_message_star(
        &self,
        owner: &OwnerContext,
        target: MessageTarget,
    ) -> Result<Option<HistoryStarFence>, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        if !contains(&connection, owner, target)? {
            return Ok(None);
        }
        let state = read_state(&connection, owner)?;
        Ok(Some(HistoryStarFence {
            generation: state.generation,
            revision: state.revision,
        }))
    }

    /// Применяет только флаг, сохраняя события, полученные после начала запроса.
    pub(crate) fn confirm_message_star(
        &self,
        owner: &OwnerContext,
        target: MessageTarget,
        starred: bool,
        before: HistoryStarFence,
    ) -> Result<StarConfirmation, StorageError> {
        let mut connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if read_state(&transaction, owner)?.generation != before.generation
            || !contains(&transaction, owner, target)?
        {
            return Ok(StarConfirmation::Stale);
        }
        if star_state(&transaction, owner, target)?
            .is_some_and(|(value, version)| version > before.revision && value != starred)
        {
            return Ok(StarConfirmation::Reconcile);
        }
        let revision = advance(&transaction, owner, false)?;
        write_star(&transaction, owner, target, starred, revision, None)?;
        transaction.commit()?;
        Ok(StarConfirmation::Applied)
    }
}

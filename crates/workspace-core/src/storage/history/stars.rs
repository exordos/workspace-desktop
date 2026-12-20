//! Хранит личную отметку отдельно от тела сообщения.
//! Ревизии упорядочивают снимки, события журнала и квитанции действий.

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use uuid::Uuid;

use super::{advance, history_message, message_revision, owner_params, read_state};
use crate::{
    context::OwnerContext,
    messenger::message_actions::MessageTarget,
    storage::{HistoryChange, HistoryScope, Storage, StorageError},
};

const REST_CONFIRMED: i64 = 1;
const PENDING_CHECK: i64 = 2;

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

/// Итог обработки личного флага в транзакции журнала.
pub(crate) enum StarEvent {
    Unchanged,               // Строка удалена или обычный снимок повторил флаг.
    Publish,                 // Флаг изменился и доступен ленте.
    Refresh,                 // Флаг совпал с REST, список может обновить серверную выдачу.
    Check { refresh: bool }, // Нужен GET. Совпадающий снимок уже может обновить список.
}

/// Точное размещение и локальная версия на момент выбора запроса.
pub(crate) struct StarCheck {
    pub target: MessageTarget, // Публичный UUID и фактический адрес сообщения.
    fence: HistoryStarFence,   // Поздний GET не меняет более свежую строку.
}

/// Добавляет таблицу к новому или существующему профилю.
pub(super) fn init(connection: &Connection) -> Result<(), StorageError> {
    connection.execute_batch(
        "CREATE TABLE IF NOT EXISTS history_star_flags (
            account_id TEXT NOT NULL, server TEXT NOT NULL, organization_id TEXT NOT NULL,
            project_id TEXT NOT NULL, user_id TEXT NOT NULL, message_id TEXT NOT NULL,
            star_stream TEXT NOT NULL, star_topic TEXT NOT NULL, is_starred INTEGER NOT NULL,
            star_revision INTEGER NOT NULL, star_effect_revision INTEGER NOT NULL,
            star_verification INTEGER NOT NULL DEFAULT 0,
            PRIMARY KEY (account_id, server, organization_id, project_id, user_id, message_id)
        );",
    )?;
    let has_verification: bool = connection.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('history_star_flags') WHERE name = 'star_verification')",
        [],
        |row| row.get(0),
    )?;
    if !has_verification {
        connection.execute_batch(
            "ALTER TABLE history_star_flags ADD COLUMN star_verification INTEGER NOT NULL DEFAULT 0;
             UPDATE history_star_flags SET star_verification = 1;",
        )?;
    }
    connection.execute_batch(
        "CREATE INDEX IF NOT EXISTS history_star_checks
         ON history_star_flags (account_id, server, organization_id, project_id, user_id, star_revision)
         WHERE star_verification = 2;",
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
        "INSERT INTO history_star_flags
            (account_id, server, organization_id, project_id, user_id, message_id,
             star_stream, star_topic, is_starred, star_revision, star_effect_revision)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, COALESCE(?11, ?10))
         ON CONFLICT (account_id, server, organization_id, project_id, user_id, message_id)
         DO UPDATE SET star_stream = excluded.star_stream, star_topic = excluded.star_topic,
            is_starred = excluded.is_starred, star_revision = excluded.star_revision,
            star_verification = CASE WHEN star_stream = excluded.star_stream AND star_topic = excluded.star_topic
                                     THEN star_verification ELSE 0 END,
            star_effect_revision = CASE WHEN ?11 IS NULL THEN excluded.star_revision
                                    ELSE history_star_flags.star_effect_revision END
         WHERE ?11 IS NULL OR history_star_flags.star_revision <= ?11",
        params![owner.account_id.0, owner.server, owner.organization_id, owner.project_id, owner.user_id,
            target.message_id.to_string(), target.scope.stream_id.to_string(), target.topic_id.to_string(),
            starred, revision, before],
    )?;
    Ok(())
}

/// Ставит или снимает ожидание GET, сохраняя значение до подтверждения.
fn set_verification(
    connection: &Connection,
    owner: &OwnerContext,
    target: MessageTarget,
    revision: i64,
    pending: bool,
) -> Result<(), StorageError> {
    connection.execute(
        "UPDATE history_star_flags
         SET star_revision = ?7, star_effect_revision = ?7, star_verification = ?8
         WHERE account_id = ?1 AND server = ?2 AND organization_id = ?3 AND project_id = ?4
           AND user_id = ?5 AND message_id = ?6",
        params![
            owner.account_id.0,
            owner.server,
            owner.organization_id,
            owner.project_id,
            owner.user_id,
            target.message_id.to_string(),
            revision,
            if pending {
                PENDING_CHECK
            } else {
                REST_CONFIRMED
            }
        ],
    )?;
    Ok(())
}

/// Личный флаг и способ проверки нового события для точного размещения.
struct StarState {
    starred: bool,        // Последнее видимое значение.
    effect_revision: i64, // Ревизия подтверждения или события для сверки POST.
    revision: i64,        // Ревизия любой записи флага для сверки GET.
    verification: i64,    // 0 в обычной проекции, 1 после REST, 2 в ожидании GET.
}

/// Читает последний флаг и ревизию подтверждения или события для точного размещения.
fn star_state(
    connection: &Connection,
    owner: &OwnerContext,
    target: MessageTarget,
) -> Result<Option<StarState>, StorageError> {
    Ok(connection
        .query_row(
            "SELECT is_starred, star_effect_revision, star_revision, star_verification FROM history_star_flags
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
            |row| Ok(StarState {
                starred: row.get(0)?,
                effect_revision: row.get(1)?,
                revision: row.get(2)?,
                verification: row.get(3)?,
            }),
        )
        .optional()?)
}

/// Сохраняет признак из нового события, даже если исходник пока не открыт.
pub(in crate::storage) fn apply_star_event(
    connection: &Connection,
    owner: &OwnerContext,
    target: MessageTarget,
    starred: bool,
) -> Result<StarEvent, StorageError> {
    if message_revision(connection, owner, &target.message_id.to_string())?.deleted {
        return Ok(StarEvent::Unchanged);
    }
    let previous = star_state(connection, owner, target)?;
    let revision = advance(connection, owner, false)?;
    if previous.as_ref().is_some_and(|state| {
        state.verification == PENDING_CHECK
            || (state.verification == REST_CONFIRMED && state.starred != starred)
    }) {
        // У REST и журнала нет общей версии. Сохраняем видимый флаг и поручаем GET сверку.
        set_verification(connection, owner, target, revision, true)?;
        return Ok(StarEvent::Check {
            refresh: previous.is_some_and(|state| state.starred == starred),
        });
    }
    write_star(connection, owner, target, starred, revision, None)?;
    Ok(match previous {
        Some(state) if state.starred == starred && state.verification == REST_CONFIRMED => {
            StarEvent::Refresh
        }
        Some(state) if state.starred == starred => StarEvent::Unchanged,
        _ => StarEvent::Publish,
    })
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
        if star_state(&transaction, owner, target)?.is_some_and(|state| {
            state.effect_revision > before.revision
                && (state.starred != starred || state.verification == PENDING_CHECK)
        }) {
            let revision = advance(&transaction, owner, false)?;
            set_verification(&transaction, owner, target, revision, true)?;
            transaction.commit()?;
            return Ok(StarConfirmation::Reconcile);
        }
        let revision = advance(&transaction, owner, false)?;
        write_star(&transaction, owner, target, starred, revision, None)?;
        set_verification(&transaction, owner, target, revision, false)?;
        transaction.commit()?;
        Ok(StarConfirmation::Applied)
    }

    /// Выбирает накопленные сверки владельца, включая очередь после перезапуска.
    pub(crate) fn pending_star_checks(
        &self,
        owner: &OwnerContext,
    ) -> Result<Vec<StarCheck>, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let generation = read_state(&connection, owner)?.generation;
        let mut query = connection.prepare(
            "SELECT message_id, star_stream, star_topic, star_revision FROM history_star_flags
             WHERE account_id = ?1 AND server = ?2 AND organization_id = ?3 AND project_id = ?4
               AND user_id = ?5 AND star_verification = 2 ORDER BY star_revision",
        )?;
        let checks = query.query_map(owner_params(owner), |row| {
            let id: String = row.get(0)?;
            let stream: String = row.get(1)?;
            let topic: String = row.get(2)?;
            Ok((id, stream, topic, row.get(3)?))
        })?;
        checks
            .map(|row| {
                let (id, stream, topic, revision) = row?;
                let parse = |value: &str| {
                    value
                        .parse::<Uuid>()
                        .map_err(|_| StorageError::InvalidHistoryPage)
                };
                let topic_id = parse(&topic)?;
                Ok(StarCheck {
                    target: MessageTarget {
                        scope: HistoryScope {
                            stream_id: parse(&stream)?,
                            topic_id: Some(topic_id),
                        },
                        topic_id,
                        message_id: parse(&id)?,
                    },
                    fence: HistoryStarFence {
                        generation,
                        revision,
                    },
                })
            })
            .collect()
    }

    /// Принимает GET только для ожидающей версии. None означает закрытый сервером доступ.
    pub(crate) fn finish_star_check(
        &self,
        owner: &OwnerContext,
        check: &StarCheck,
        starred: Option<bool>,
    ) -> Result<Option<bool>, StorageError> {
        let mut connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if read_state(&transaction, owner)?.generation != check.fence.generation
            || message_revision(&transaction, owner, &check.target.message_id.to_string())?.deleted
        {
            return Ok(None);
        }
        let Some(state) = star_state(&transaction, owner, check.target)?.filter(|state| {
            state.verification == PENDING_CHECK && state.revision == check.fence.revision
        }) else {
            return Ok(None);
        };
        let revision = advance(&transaction, owner, false)?;
        if let Some(starred) = starred {
            write_star(&transaction, owner, check.target, starred, revision, None)?;
        }
        set_verification(&transaction, owner, check.target, revision, false)?;
        transaction.commit()?;
        Ok(starred.filter(|value| *value != state.starred))
    }
}

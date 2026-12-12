//! Сравнивает серверные версии опроса и записывает тело вместе с личным состоянием.

use rusqlite::{Connection, TransactionBehavior, params};
use serde_json::Value;
use uuid::Uuid;

use crate::{
    messenger::message_actions::{MessageTarget, PollVote},
    storage::MessagePlacement,
};

use super::{
    HistoryEventEffect, HistoryMessage, HistoryTime, MEDIA_PROJECTION_CONFLICT, Message,
    MessageBody, OwnerContext, Storage, StorageError, history_message, message_revision,
    project_media_message, read_state, record_creation, write_read,
};

/// Признаки размещения и доступа в момент, когда голос отправили на сервер.
pub(crate) struct PollVoteFence {
    generation: i64, // Поколение локального журнала после последнего сброса доступа.
    created_at: HistoryTime, // Время создания исходного размещения.
    author_id: Option<Uuid>, // Автор исходного размещения.
}

/// Видимое изменение истории после ответа о создании.
pub(crate) enum PollCreationChange {
    Inserted,  // Строка впервые записана по этому адресу.
    Updated,   // Строка уже была в истории, ответ обновил состояние опроса.
    Unchanged, // История уже содержит этот или более новый опрос.
}

/// Читает серверную версию только из вынесенного сервером состояния опроса.
fn revision(payload: &Value) -> Option<u64> {
    payload.get("_poll_state")?.get("revision")?.as_u64()
}

/// Выбирает согласованную пару из тела и состояния. Для прежней версии учитывает только закрытие.
fn merged_poll(current: &Value, incoming: &Value) -> Value {
    match (revision(current), revision(incoming)) {
        (None, _) => incoming.clone(),
        (Some(old), Some(new)) if new > old => incoming.clone(),
        (Some(old), Some(new))
            if old == new
                && current["_poll_state"]["is_closed"].as_bool() != Some(true)
                && incoming["_poll_state"]["is_closed"].as_bool() == Some(true) =>
        {
            // Дедлайн может закрыть опрос без изменения серверной версии.
            let mut closed = current.clone();
            closed["_poll_state"]["is_closed"] = Value::Bool(true);
            closed
        }
        _ => current.clone(),
    }
}

/// Удерживает более новый опрос при загрузке даже тогда, когда остальная страница пригодна.
pub(super) fn merge_page_body(
    connection: &Connection,
    owner: &OwnerContext,
    message: &HistoryMessage,
) -> Result<Option<MessageBody>, StorageError> {
    let MessageBody::Poll(incoming) = &message.body else {
        return Ok(None);
    };
    let Some(current) = history_message(connection, owner, message.id)? else {
        return Ok(None);
    };
    let MessageBody::Poll(current) = current.body else {
        return Ok(None);
    };
    Ok(Some(MessageBody::Poll(merged_poll(&current, incoming))))
}

/// Применяет обновление журнала напрямую, если в истории сохранился тот же опрос и адрес.
pub(in crate::storage) fn apply_event(
    connection: &Connection,
    owner: &OwnerContext,
    message: &Message,
    placement: Option<&MessagePlacement>,
) -> Result<Option<HistoryEventEffect>, StorageError> {
    let (MessageBody::Poll(incoming), Ok(id)) = (&message.body, message.id.parse::<Uuid>()) else {
        return Ok(None);
    };
    let Some(current) = history_message(connection, owner, id)? else {
        return Ok(None);
    };
    let MessageBody::Poll(payload) = &current.body else {
        return Ok(None);
    };
    if placement.is_none_or(|address| {
        address.stream_id.parse() != Ok(current.stream_id)
            || address.topic_id.parse() != Ok(current.topic_id)
    }) || !current_address(connection, owner, &message.id)?
    {
        return Ok(Some(HistoryEventEffect::Reconcile));
    }
    if revision(payload).is_none() && revision(incoming).is_none() {
        // Старые снимки без серверной версии сверяем по общим правилам истории.
        return Ok(None);
    }
    let changed = update_poll(connection, owner, id, payload, incoming)?;
    Ok(Some(if changed {
        HistoryEventEffect::PollUpdated
    } else {
        HistoryEventEffect::Known
    }))
}

/// Проверяет принадлежность варианта единственному вопросу поддерживаемого опроса.
fn supports_vote(body: &MessageBody, vote: PollVote) -> bool {
    let MessageBody::Poll(payload) = body else {
        return false;
    };
    let Some(questions) = payload.get("questions").and_then(Value::as_array) else {
        return false;
    };
    let [question] = questions.as_slice() else {
        return false;
    };
    payload.get("multiple_answers").and_then(Value::as_bool) == Some(false)
        && uuid_field(question) == Some(vote.question_id)
        && question
            .get("options")
            .and_then(Value::as_array)
            .is_some_and(|options| {
                options
                    .iter()
                    .any(|option| uuid_field(option) == Some(vote.option_id))
            })
}

/// Читает UUID вопроса или варианта из серверного тела.
fn uuid_field(value: &Value) -> Option<Uuid> {
    value.get("uuid")?.as_str()?.parse().ok()
}

/// Сверяет точный адрес строки с маршрутом команды.
fn matches_target(message: &HistoryMessage, target: MessageTarget) -> bool {
    message.id == target.message_id
        && message.stream_id == target.scope.stream_id
        && message.topic_id == target.topic_id
        && message.metadata.native_source == Some(true)
}

/// Пропускает размещение, только если журнал не удалил его и не отправил на сверку адреса.
fn current_address(
    connection: &Connection,
    owner: &OwnerContext,
    id: &str,
) -> Result<bool, StorageError> {
    let stored = message_revision(connection, owner, id)?;
    Ok(!stored.deleted && stored.media_projection != MEDIA_PROJECTION_CONFLICT)
}

/// Обновляет только связку тела и состояния, оставляя время и пользовательские флаги как есть.
fn update_poll(
    connection: &Connection,
    owner: &OwnerContext,
    id: Uuid,
    current: &Value,
    incoming: &Value,
) -> Result<bool, StorageError> {
    let merged = merged_poll(current, incoming);
    if &merged == current {
        return Ok(false);
    }
    let id = id.to_string();
    let payload = serde_json::to_string(&merged).map_err(StorageError::KeyServicePayload)?;
    // У опроса своя версия. Страницы могут независимо подтвердить признаки чтения и реакции.
    connection.execute(
        "UPDATE sync_messages SET key_service_payload = ?7 WHERE account_id = ?1 AND server = ?2
         AND organization_id = ?3 AND project_id = ?4 AND user_id = ?5 AND message_id = ?6",
        params![
            owner.account_id.0,
            owner.server,
            owner.organization_id,
            owner.project_id,
            owner.user_id,
            id,
            payload,
        ],
    )?;
    Ok(true)
}

impl Storage {
    /// Закрепляет существующий опрос и поколение доступа перед запросом выбора.
    pub(crate) fn prepare_poll_vote(
        &self,
        owner: &OwnerContext,
        target: MessageTarget,
        vote: PollVote,
    ) -> Result<Option<PollVoteFence>, StorageError> {
        let connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        if !current_address(&connection, owner, &target.message_id.to_string())? {
            return Ok(None);
        }
        let generation = read_state(&connection, owner)?.generation;
        Ok(history_message(&connection, owner, target.message_id)?
            .filter(|message| matches_target(message, target) && supports_vote(&message.body, vote))
            .map(|message| PollVoteFence {
                generation,
                created_at: message.metadata.created_at,
                author_id: message.metadata.author_id,
            }))
    }

    /// Применяет ответ для всё ещё доступной строки, не меняя позицию чтения журнала.
    pub(crate) fn confirm_poll_vote(
        &self,
        owner: &OwnerContext,
        target: MessageTarget,
        fence: &PollVoteFence,
        receipt: &HistoryMessage,
    ) -> Result<Option<bool>, StorageError> {
        if !matches_target(receipt, target)
            || receipt.metadata.created_at != fence.created_at
            || receipt.metadata.author_id != fence.author_id
        {
            return Ok(None);
        }
        let mut connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if read_state(&transaction, owner)?.generation != fence.generation
            || !current_address(&transaction, owner, &target.message_id.to_string())?
        {
            return Ok(None);
        }
        let Some(current) = history_message(&transaction, owner, target.message_id)? else {
            return Ok(None);
        };
        if !matches_target(&current, target)
            || current.metadata.created_at != fence.created_at
            || current.metadata.author_id != fence.author_id
        {
            return Ok(None);
        }
        let (MessageBody::Poll(current), MessageBody::Poll(incoming)) =
            (&current.body, &receipt.body)
        else {
            return Ok(None);
        };
        let changed = update_poll(&transaction, owner, target.message_id, current, incoming)?;
        transaction.commit()?;
        drop(connection);
        if changed {
            self.notify_catalog_rows();
        }
        Ok(Some(changed))
    }

    /// Записывает первый снимок создания либо сливает повторный ответ с существующей строкой.
    pub(crate) fn confirm_poll_creation(
        &self,
        owner: &OwnerContext,
        generation: i64,
        receipt: &HistoryMessage,
    ) -> Result<Option<(HistoryMessage, PollCreationChange)>, StorageError> {
        let MessageBody::Poll(incoming) = &receipt.body else {
            return Ok(None);
        };
        let mut connection = self.connection.lock().map_err(|_| StorageError::Poisoned)?;
        let transaction = connection.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let id = receipt.id.to_string();
        if read_state(&transaction, owner)?.generation != generation
            || !current_address(&transaction, owner, &id)?
        {
            return Ok(None);
        }
        let effect = if let Some(current) = history_message(&transaction, owner, receipt.id)? {
            let MessageBody::Poll(current_payload) = &current.body else {
                return Ok(None);
            };
            if current.stream_id != receipt.stream_id
                || current.topic_id != receipt.topic_id
                || current.metadata.author_id != receipt.metadata.author_id
                || current.metadata.created_at != receipt.metadata.created_at
            {
                return Ok(None);
            }
            if update_poll(&transaction, owner, receipt.id, current_payload, incoming)? {
                PollCreationChange::Updated
            } else {
                PollCreationChange::Unchanged
            }
        } else {
            let (payload, _) = receipt.body.key_service_parts()?;
            let placement = MessagePlacement {
                stream_id: receipt.stream_id.to_string(),
                topic_id: receipt.topic_id.to_string(),
            };
            let inserted = transaction.execute(
                "INSERT OR IGNORE INTO sync_messages (
                    account_id, server, organization_id, project_id, user_id, message_id, text,
                    stream_id, topic_id, author_id, created_at, updated_at, key_service_payload, native_source
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    owner.account_id.0, owner.server, owner.organization_id, owner.project_id, owner.user_id,
                    id, placement.stream_id, placement.topic_id, receipt.metadata.author_id.map(|id| id.to_string()),
                    receipt.metadata.created_at.as_str(), receipt.metadata.updated_at.as_ref().map(HistoryTime::as_str),
                    payload, receipt.metadata.native_source,
                ],
            )?;
            if inserted == 0 {
                return Ok(None);
            }
            let revision = record_creation(
                &transaction,
                owner,
                &Message {
                    id,
                    body: receipt.body.clone(),
                },
                Some(&placement),
                Some(&receipt.metadata),
            )?;
            if let Some(read) = receipt.read {
                write_read(&transaction, owner, receipt.id, read, revision, Some(0))?;
            }
            project_media_message(&transaction, owner, &receipt.id.to_string())?;
            PollCreationChange::Inserted
        };
        let result = history_message(&transaction, owner, receipt.id)?;
        transaction.commit()?;
        drop(connection);
        if !matches!(effect, PollCreationChange::Unchanged) {
            self.notify_catalog_rows();
        }
        Ok(result.map(|message| (message, effect)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// Проверяет, что прежняя версия не меняет ни формулировку, ни подтверждённый выбор.
    #[test]
    fn older_poll_snapshot_preserves_payload_and_personal_state() {
        let current = json!({
            "questions": [{"text": "Новая формулировка"}],
            "_poll_state": {"revision": 8, "is_closed": false, "my_votes": ["свой голос"]},
        });
        let stale = json!({
            "questions": [{"text": "Старая формулировка"}],
            "_poll_state": {"revision": 7, "is_closed": true, "my_votes": []},
        });
        assert_eq!(merged_poll(&current, &stale), current);
        assert_eq!(merged_poll(&stale, &current), current);
    }

    /// Проверяет, что закрытие по таймеру применяется один раз даже при повторах страницы.
    #[test]
    fn equal_poll_revision_can_close_but_cannot_reopen() {
        let open = json!({"_poll_state": {"revision": 8, "is_closed": false, "my_votes": []}});
        let closed = json!({"_poll_state": {"revision": 8, "is_closed": true, "my_votes": []}});
        assert_eq!(merged_poll(&open, &closed), closed);
        assert_eq!(merged_poll(&closed, &open), closed);
    }
}

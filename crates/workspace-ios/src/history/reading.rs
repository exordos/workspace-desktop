//! Передаёт Core видимые непрочитанные строки и сверяет серверные флаги текущего окна.

use std::collections::{HashMap, HashSet};

use tokio::{sync::watch, task::JoinSet};
use uuid::Uuid;
use workspace_core::{
    messenger::{
        message_actions::MessageTarget,
        read::{READ_OBSERVED_LIMIT, ReadBoundary, ReadRequestState},
    },
    storage::{HistoryScope, HistoryWindow},
};

use super::{MobileComposerAvailability, MobileHistoryStatus, Worker};

/// Отмечает темы, в которых сигнал восстановления пришёл до завершения заявки.
#[derive(Default)]
pub(super) struct ReadObservations {
    active: bool, // Последний обработанный отчёт активности экрана.
    requests: HashMap<Uuid, watch::Receiver<ReadRequestState>>, // Последняя заявка точной темы.
    waiting: HashSet<Uuid>, // Темы, для которых уже запланирован повтор.
    retries: JoinSet<Uuid>, // Ждёт окончания только тех заявок, которые нужно пересмотреть.
}

impl ReadObservations {
    /// Возвращает true при появлении активного экрана, даже без видимых непрочитанных.
    pub(super) fn set_active(&mut self, active: bool) -> bool {
        let previous = std::mem::replace(&mut self.active, active);
        active && !previous
    }

    /// Проверяет, ожидается ли завершение хотя бы одной заявки.
    pub(super) fn has_retries(&self) -> bool {
        !self.retries.is_empty()
    }

    /// Возвращает тему, для которой можно повторно оценить текущий кадр.
    pub(super) async fn next_retry(&mut self) -> Option<Uuid> {
        let topic = self.retries.join_next().await?.ok()?;
        self.waiting.remove(&topic);
        Some(topic)
    }

    /// Не отправляет тот же кадр раньше окончания текущей проверки префикса.
    fn defer_if_pending(&mut self, topic: Uuid) -> bool {
        let Some(request) = self.requests.get(&topic) else {
            return false;
        };
        if !matches!(*request.borrow(), ReadRequestState::Pending(_)) {
            return false;
        }
        if self.waiting.insert(topic) {
            let mut request = request.clone();
            self.retries.spawn(async move {
                let _ = request
                    .wait_for(|state| !matches!(state, ReadRequestState::Pending(_)))
                    .await;
                topic
            });
        }
        true
    }
}

/// Область неточного уведомления, которую ещё надо сверить с сервером.
#[derive(Default)]
pub(super) struct ReadRevalidation(Option<Option<HistoryScope>>); // Some(None) означает всё окно.

impl ReadRevalidation {
    /// Сохраняет точную тему, пока уведомления не затронули разные части окна.
    pub(super) fn merge(&mut self, scope: Option<HistoryScope>) {
        self.0 = Some(match self.0 {
            Some(pending) if pending != scope => None,
            _ => scope,
        });
    }
}

impl Worker {
    /// Принимает события стрима целиком и события точной темы в пределах окна.
    pub(super) fn read_scope_matches(&self, scope: HistoryScope) -> bool {
        self.address.scope.stream_id == scope.stream_id
            && (scope.topic_id.is_none() || self.address.includes(scope))
    }

    /// Наблюдает текущий кадр и ограничивает повтор темами изменившихся флагов.
    pub(super) fn observe_read(&mut self, changed: Option<HistoryScope>, wait_for_result: bool) {
        let report = self.visibility.borrow();
        let closed = self.read_closed.borrow();
        let Some(ids) = report.as_ref() else { return };
        let Some((executor, window)) = self
            .services
            .read_executor
            .as_ref()
            .zip(self.window.as_ref())
        else {
            return;
        };
        if *closed
            || self.first_unread_position.is_some()
            || self.awaiting_fresh_visibility
            || !self.reads.active
            || ids.is_empty()
            || self.updates.borrow().status != MobileHistoryStatus::Ready
            || self.address.confirmed(&self.auth, || ()).is_none()
            || !self.address.visible(&self.auth)
        {
            return;
        }
        let _executor = executor.enter();
        for (boundary, seen) in visible_read_candidates(window, ids) {
            let topic = boundary.target.topic_id;
            if changed
                .and_then(|scope| scope.topic_id)
                .is_some_and(|id| id != topic)
                || (wait_for_result && self.reads.defer_if_pending(topic))
            {
                continue;
            }
            match self.services.source.enqueue_read(
                self.services.sync.clone(),
                &self.address.owner,
                self.address.generation,
                boundary,
                seen,
            ) {
                Ok(request) => {
                    self.reads.requests.insert(topic, request);
                }
                Err(error) => log::debug!("mobile_history event=read_not_queued reason={error}"),
            }
        }
        self.reads
            .requests
            .retain(|_, request| matches!(*request.borrow(), ReadRequestState::Pending(_)));
    }

    /// Повторяет одну отложенную сверку после события, фокуса или восстановления соединения.
    pub(super) async fn retry_read_revalidation(
        &mut self,
        status: MobileHistoryStatus,
        availability: MobileComposerAvailability,
    ) {
        if status != MobileHistoryStatus::Ready
            || self.first_unread_position.is_some()
            || self.awaiting_fresh_visibility
            || !self.reads.active
            || self.visibility.borrow().is_none()
            || *self.read_closed.borrow()
            || self.address.confirmed(&self.auth, || ()).is_none()
            || !self.address.visible(&self.auth)
        {
            return;
        }
        let Some(window) = &self.window else { return };
        let Some(scope) = self.read_revalidation.0 else {
            return;
        };
        match self
            .services
            .source
            .refresh_history_read(
                &self.services.sync,
                &self.address.owner,
                self.address.generation,
                self.address.scope,
                window.id,
                scope,
            )
            .await
        {
            Ok(()) => {
                self.read_revalidation.0 = None;
                self.refresh(status, availability);
                // Несовпадение могло исчезнуть перед окном без изменения видимых флагов.
                self.observe_read(scope, true);
            }
            Err(error) => {
                log::debug!("mobile_history event=read_revalidation_failed reason={error}")
            }
        }
    }
}

/// Собирает непрочитанные UUID в порядке Core и не переносит границу между темами.
fn visible_read_candidates(
    window: &HistoryWindow,
    visible: &HashSet<Uuid>,
) -> impl Iterator<Item = (ReadBoundary, Vec<Uuid>)> {
    let mut topics = HashMap::<_, (ReadBoundary, Vec<Uuid>)>::new();
    if !window.needs_refresh {
        for row in &window.messages {
            if row.read != Some(false) || !row.read_eligible() || !visible.contains(&row.id) {
                continue;
            }
            let candidate = ReadBoundary {
                target: MessageTarget {
                    scope: window.scope,
                    topic_id: row.topic_id,
                    message_id: row.id,
                },
                created_at: row.metadata.created_at.clone(),
            };
            let (boundary, seen) = topics
                .entry(row.topic_id)
                .or_insert_with(|| (candidate.clone(), Vec::new()));
            if seen.len() < READ_OBSERVED_LIMIT {
                *boundary = candidate;
                seen.push(row.id);
            }
        }
    }
    topics.into_values()
}

#[cfg(test)]
mod tests {
    use workspace_core::storage::{
        HistoryEdge, HistoryMessage, HistoryMetadata, HistoryTime, MessageBody,
    };

    use super::*;

    /// Восстановление соединения и изменение флагов ждут текущую заявку только один раз.
    #[tokio::test]
    async fn read_retry_waits_for_current_request_and_coalesces_signals() {
        use workspace_core::messenger::read::{PendingRead, ReadPhase, UnreadAnchor};

        let topic = Uuid::from_u128(1);
        let boundary = ReadBoundary {
            target: MessageTarget {
                scope: HistoryScope {
                    stream_id: Uuid::from_u128(2),
                    topic_id: Some(topic),
                },
                topic_id: topic,
                message_id: Uuid::from_u128(3),
            },
            created_at: HistoryTime::parse("2026-01-01T12:04:00Z").unwrap(),
        };
        let mut reads = ReadObservations::default();
        for outcome in [
            ReadRequestState::Blocked(UnreadAnchor {
                boundary: boundary.clone(),
                eligible: true,
            }),
            ReadRequestState::Failed(boundary.target.message_id),
        ] {
            let (request, updates) = watch::channel(ReadRequestState::Pending(PendingRead {
                message_id: boundary.target.message_id,
                phase: ReadPhase::Queued,
            }));
            reads.requests.insert(topic, updates);
            assert!(!reads.defer_if_pending(Uuid::from_u128(4)));
            assert!(reads.defer_if_pending(topic));
            assert!(reads.defer_if_pending(topic));
            request.send_replace(outcome);
            assert_eq!(reads.next_retry().await, Some(topic));
            assert!(!reads.has_retries());
            assert!(!reads.defer_if_pending(topic));
        }
    }

    /// Повторный фокус запускает сверку даже при пустом кадре.
    #[test]
    fn read_recovery_requires_inactive_to_active_transition() {
        let mut reads = ReadObservations::default();
        assert!(!reads.set_active(false));
        assert!(reads.set_active(true));
        assert!(!reads.set_active(true));
        assert!(!reads.set_active(false));
        assert!(reads.set_active(true));
    }

    /// После двух неточных уведомлений повтор охватывает всё текущее окно.
    #[test]
    fn read_revalidation_merges_scopes() {
        let scope = HistoryScope {
            stream_id: Uuid::from_u128(1),
            topic_id: Some(Uuid::from_u128(2)),
        };
        let mut pending = ReadRevalidation::default();
        assert_eq!(pending.0, None);
        pending.merge(Some(scope));
        pending.merge(Some(scope));
        assert_eq!(pending.0, Some(Some(scope)));
        pending.merge(Some(HistoryScope {
            topic_id: Some(Uuid::from_u128(3)),
            ..scope
        }));
        assert_eq!(pending.0, Some(None));
        pending.merge(Some(scope));
        assert_eq!(pending.0, Some(None));
    }

    /// Даже в личке границы остаются раздельными и берутся из видимой части окна.
    #[test]
    fn read_targets_use_visible_native_rows_and_exact_topics() {
        let stream_id = Uuid::from_u128(10);
        let topic = Uuid::from_u128(11);
        let other_topic = Uuid::from_u128(12);
        let row = |id, topic_id, read, native_source| HistoryMessage {
            id: Uuid::from_u128(id),
            stream_id,
            topic_id,
            body: MessageBody::Markdown(String::new()),
            metadata: HistoryMetadata {
                author_id: None,
                created_at: HistoryTime::parse("2026-01-01T12:04:00Z").unwrap(),
                updated_at: None,
                native_source,
            },
            reactions: vec![],
            read,
            starred: None,
        };
        let mut window = HistoryWindow {
            id: 1,
            scope: HistoryScope {
                stream_id,
                topic_id: None,
            },
            messages: vec![
                row(1, topic, Some(false), Some(true)),
                row(2, topic, Some(false), Some(true)),
                row(3, other_topic, Some(false), Some(true)),
                row(4, topic, Some(false), Some(false)),
                row(5, topic, None, Some(true)),
                row(6, topic, Some(true), Some(true)),
                row(7, topic, Some(false), Some(true)),
            ],
            older: HistoryEdge::End,
            newer: HistoryEdge::End,
            needs_refresh: false,
        };
        let ids = (1..=6).map(Uuid::from_u128).collect();
        let candidates: HashMap<_, _> = visible_read_candidates(&window, &ids)
            .map(|(boundary, seen)| {
                assert_eq!(boundary.target.scope, window.scope);
                (boundary.target.topic_id, (boundary.target.message_id, seen))
            })
            .collect();

        assert_eq!(
            candidates[&topic],
            (
                Uuid::from_u128(2),
                vec![Uuid::from_u128(1), Uuid::from_u128(2)]
            )
        );
        assert_eq!(
            candidates[&other_topic],
            (Uuid::from_u128(3), vec![Uuid::from_u128(3)])
        );
        window.needs_refresh = true;
        assert!(visible_read_candidates(&window, &ids).next().is_none());
    }
}

//! Связывает подтверждённое состояние опроса и действия бабла с открытой историей.

use std::{collections::HashMap, rc::Rc, time::SystemTime};

use chrono::{DateTime, Utc};
use gpui::{Context, Task, WeakEntity};
use serde_json::Value;
use uuid::Uuid;
use workspace_core::{
    messenger::message_actions::{MessageTarget, PollVote},
    storage::{HistoryMessage, MessageBody},
};

use super::{Conversation, State};
use crate::gpui_client::contracts::ConversationAddress;

/// Временная обратная связь по одному вопросу.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum VoteFeedback {
    Sending(Uuid),         // UUID текущего запроса.
    Reading(Option<Uuid>), // Ждём снимок, начатый после указанного запроса истории.
    Failed,                // Последнее действие не удалось и доступно для повтора.
}

/// Адрес вопроса внутри истории текущего входа.
type QuestionKey = (Uuid, Uuid);

/// Ход голосования и ближайший срок в открытом окне.
#[derive(Default)]
pub(super) struct MessagePolls {
    feedback: Rc<HashMap<QuestionKey, VoteFeedback>>, // Состояния по UUID сообщения и вопроса.
    deadline: Option<(DateTime<Utc>, Task<()>)>, // Таймер ближайшего срока, отменяется при закрытии окна.
}

/// Снимок обратной связи, с которым отрисовывается список.
#[derive(Clone)]
pub(super) struct PollControls {
    conversation: WeakEntity<Conversation>, // Экран, которому передаётся действие.
    address: ConversationAddress, // Полный адрес исходного кадра, включая владельца и поколение.
    feedback: Rc<HashMap<QuestionKey, VoteFeedback>>, // Состояние из того же кадра.
}

impl PollControls {
    /// Передаёт действие экрану только пока открыт исходный разговор.
    pub(super) fn vote(&self, message: Uuid, vote: PollVote, app: &mut gpui::App) {
        let _ = self.conversation.update(app, |view, cx| {
            if view.address == self.address {
                view.vote_in_poll(message, vote, cx);
            }
        });
    }

    /// Возвращает ход запроса отдельного вопроса.
    pub(super) fn feedback(&self, message: Uuid, question: Uuid) -> Option<VoteFeedback> {
        self.feedback.get(&(message, question)).copied()
    }
}

/// Возвращает срок опроса с часовым поясом сервера.
fn deadline(payload: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(payload.get("closes_at")?.as_str()?)
        .ok()
        .map(|date| date.with_timezone(&Utc))
}

/// Читает системное время для сопоставления со сроком сервера.
pub(super) fn now_utc() -> DateTime<Utc> {
    SystemTime::now().into()
}

/// Проверяет серверное закрытие и локальное истечение срока.
pub(super) fn closed(payload: &Value, now: DateTime<Utc>) -> bool {
    payload
        .pointer("/_poll_state/is_closed")
        .and_then(Value::as_bool)
        == Some(true)
        || deadline(payload).is_some_and(|date| date <= now)
}

/// Находит личный выбор по UUID вопроса из серверного состояния.
pub(super) fn my_options<'a>(payload: &'a Value, question: &str) -> &'a [Value] {
    payload
        .pointer("/_poll_state/my_votes")
        .and_then(Value::as_array)
        .and_then(|votes| {
            votes
                .iter()
                .find(|vote| vote.get("question_uuid").and_then(Value::as_str) == Some(question))
        })
        .and_then(|vote| vote.get("option_uuids")?.as_array())
        .map_or(&[], Vec::as_slice)
}

/// Проверяет, поддерживается ли действие для этого формата и состояния.
pub(super) fn supports_vote(payload: &Value) -> bool {
    payload
        .pointer("/_poll_state/is_closed")
        .and_then(Value::as_bool)
        == Some(false)
        && payload.get("multiple_answers").and_then(Value::as_bool) == Some(false)
        && payload
            .get("questions")
            .and_then(Value::as_array)
            .is_some_and(|questions| questions.len() == 1)
        && !closed(payload, now_utc())
}

/// Проверяет, допускают ли правила изменение уже поданного голоса.
pub(super) fn can_change_vote(payload: &Value, own: &[Value]) -> bool {
    own.is_empty() || payload.get("allow_revote").and_then(Value::as_bool) == Some(true)
}

impl Conversation {
    /// Проверяет, что открыт нативный незашифрованный разговор с конкретной темой.
    fn poll_voting_available(&self) -> bool {
        self.has_access()
            && self.avatar_runtime.is_some()
            && self.address.route.scope.topic_id.is_some()
            && self.heading.native_markdown
            && self.heading.encrypted == Some(false)
            && !self.heading.direct
            && !self.is_archived()
            && !self.message_selection.is_active()
    }

    /// Передаёт состояние окна и действия в отрисовку опросов.
    pub(super) fn poll_controls(&self, cx: &Context<Self>) -> Option<PollControls> {
        self.poll_voting_available().then(|| PollControls {
            conversation: cx.entity().downgrade(),
            address: self.address.clone(),
            feedback: self.message_polls.feedback.clone(),
        })
    }

    /// Находит подтверждённое размещение в истории или среди серверных квитанций.
    fn poll_message(&self, id: Uuid) -> Option<&HistoryMessage> {
        let State::Ready(history) = &self.state else {
            return None;
        };
        let scope = self.address.route.scope;
        history
            .messages
            .iter()
            .chain(&self.viewport.sent)
            .find(|row| {
                row.id == id
                    && row.stream_id == scope.stream_id
                    && scope.topic_id == Some(row.topic_id)
            })
    }

    /// Повторно проверяет данные строки и отправляет одно действие для вопроса.
    fn vote_in_poll(&mut self, id: Uuid, vote: PollVote, cx: &mut Context<Self>) {
        let question = vote.question_id;
        let option = vote.option_id;
        let selected = vote.selected;
        let key = (id, question);
        if !self.poll_voting_available()
            || matches!(
                self.message_polls.feedback.get(&key),
                Some(VoteFeedback::Sending(_) | VoteFeedback::Reading(_))
            )
        {
            return;
        }
        let Some(runtime) = self.avatar_runtime.clone() else {
            return;
        };
        let Some(row) = self.poll_message(id) else {
            return;
        };
        let MessageBody::Poll(payload) = &row.body else {
            return;
        };
        let question_id = question.to_string();
        let option_id = option.to_string();
        let own = my_options(payload, &question_id);
        if !supports_vote(payload)
            || !can_change_vote(payload, own)
            || payload.pointer("/questions/0/uuid").and_then(Value::as_str)
                != Some(question_id.as_str())
            || !payload
                .pointer("/questions/0/options")
                .and_then(Value::as_array)
                .is_some_and(|options| {
                    options.iter().any(|option| {
                        option.get("uuid").and_then(Value::as_str) == Some(option_id.as_str())
                    })
                })
            || selected
                == own
                    .iter()
                    .any(|vote| vote.as_str() == Some(option_id.as_str()))
        {
            return;
        }
        let address = self.address.clone();
        let target = MessageTarget {
            scope: address.route.scope,
            topic_id: row.topic_id,
            message_id: id,
        };
        let operation = Uuid::new_v4();
        Rc::make_mut(&mut self.message_polls.feedback)
            .insert(key, VoteFeedback::Sending(operation));
        self.viewport.invalidate_row_height(id);
        cx.notify();
        log::debug!("gpui_history op_id={operation} event=poll_vote_started message_id={id}");
        cx.spawn(async move |entity, cx| {
            let reply = runtime
                .conversation(address, move |services, address| async move {
                    services
                        .messenger
                        .vote_in_poll(&services.sync, &address.route.owner, address.generation, target, vote)
                        .await
                })
                .await;
            let success = matches!(reply.value, Ok(Ok(())));
            log::debug!(
                "gpui_history op_id={operation} event=poll_vote_completed message_id={id} success={success}"
            );
            let _ = entity.update(cx, |view, cx| {
                view.finish_poll_vote(&reply.address, key, operation, success, cx);
            });
        }).detach();
    }

    /// Применяет результат только к запросу, которому он принадлежит.
    fn finish_poll_vote(
        &mut self,
        address: &ConversationAddress,
        key: QuestionKey,
        operation: Uuid,
        success: bool,
        cx: &mut Context<Self>,
    ) {
        if self.address != *address
            || self.message_polls.feedback.get(&key) != Some(&VoteFeedback::Sending(operation))
        {
            return;
        }
        let (id, question) = key;
        let question_id = question.to_string();
        let current_question = self.poll_message(id).is_some_and(|row| {
            matches!(&row.body, MessageBody::Poll(payload)
                if payload.pointer("/questions/0/uuid").and_then(Value::as_str) == Some(question_id.as_str()))
        });
        let feedback = Rc::make_mut(&mut self.message_polls.feedback);
        if !current_question {
            feedback.remove(&key);
            return;
        }
        let outcome = if success {
            VoteFeedback::Reading(self.active.map(|flight| flight.id))
        } else {
            VoteFeedback::Failed
        };
        feedback.insert(key, outcome);
        // Перечитываем локальное окно, куда Core записал подтверждение и события Sync.
        self.queue_read(cx);
        self.viewport.invalidate_row_height(id);
        cx.notify();
    }

    /// Снимает ожидание после завершения чтения, начатого после подтверждения Core.
    pub(super) fn finish_poll_read(&mut self, completed: Uuid) {
        Rc::make_mut(&mut self.message_polls.feedback).retain(|&(id, _), feedback| {
            if matches!(feedback, VoteFeedback::Reading(previous) if *previous != Some(completed)) {
                self.viewport.invalidate_row_height(id);
                false
            } else {
                true
            }
        });
    }

    /// Убирает ошибки строк, которые покинули наблюдаемое окно.
    pub(super) fn prune_poll_failures(&mut self) {
        let State::Ready(history) = &self.state else {
            return;
        };
        Rc::make_mut(&mut self.message_polls.feedback).retain(|&(id, _), feedback| {
            *feedback != VoteFeedback::Failed
                || history
                    .messages
                    .iter()
                    .chain(&self.viewport.sent)
                    .any(|row| row.id == id)
        });
    }

    /// Сообщает тесту окна, ждёт ли опрос завершения записи или чтения.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_poll_vote_pending(&self, id: Uuid) -> bool {
        self.message_polls
            .feedback
            .iter()
            .any(|(&(message, _), feedback)| {
                id == message
                    && matches!(
                        feedback,
                        VoteFeedback::Sending(_) | VoteFeedback::Reading(_)
                    )
            })
    }

    /// Будит отрисовку в ближайший срок, даже если сервер не прислал новое событие.
    pub(super) fn arm_poll_deadline(&mut self, cx: &mut Context<Self>) {
        let State::Ready(history) = &self.state else {
            return;
        };
        let now = now_utc();
        let next = history
            .messages
            .iter()
            .chain(&self.viewport.sent)
            .filter_map(|row| {
                let MessageBody::Poll(payload) = &row.body else {
                    return None;
                };
                (!closed(payload, now)).then(|| deadline(payload)).flatten()
            })
            .min();
        if self.message_polls.deadline.as_ref().map(|(date, _)| *date) == next {
            return;
        }
        self.message_polls.deadline = next.map(|date| {
            let timer = cx.background_executor().timer((date - now).to_std().unwrap_or_default());
            let task = cx.spawn(async move |entity, cx| {
                timer.await;
                let _ = entity.update(cx, |view, cx| {
                    if let State::Ready(history) = &view.state {
                        for row in history.messages.iter().chain(&view.viewport.sent) {
                            if matches!(&row.body, MessageBody::Poll(payload) if deadline(payload) == Some(date)) {
                                view.viewport.invalidate_row_height(row.id);
                            }
                        }
                    }
                    view.message_polls.deadline = None;
                    view.arm_poll_deadline(cx);
                    cx.notify();
                });
            });
            (date, task)
        });
    }
}

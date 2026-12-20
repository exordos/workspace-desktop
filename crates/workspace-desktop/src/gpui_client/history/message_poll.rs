//! Связывает подтверждённое состояние опроса и действия бабла с открытой историей.

use std::{collections::HashMap, rc::Rc, time::SystemTime};

use chrono::{DateTime, Utc};
use gpui::{Context, Task, WeakEntity};
use serde_json::Value;
use uuid::Uuid;
use workspace_core::{
    messenger::message_actions::{
        MessageTarget, PollOption, PollOptionVoters, PollVote, poll_option_voters,
    },
    storage::{HistoryMessage, MessageBody},
};

use super::{Conversation, State};
use crate::gpui_client::contracts::ConversationAddress;

/// Временная обратная связь по одному вопросу.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum VoteFeedback {
    /// Запрос отправлен, личный выбор может обновиться раньше ответа.
    Sending {
        operation: Uuid, // UUID текущего запроса.
        vote: PollVote,  // Исходный выбор или отзыв.
        confirmed: bool, // Хотя бы один снимок уже показал нужный выбор.
    },
    /// Сервер подтвердил запись, ждём её в истории.
    Reading {
        vote: PollVote,         // Действие, подтверждённое сервером.
        previous: Option<Uuid>, // Чтение, уже выполнявшееся при подтверждении.
    },
    Failed(PollVote), // Сохраняет точный выбор или отзыв для повтора.
}

/// Адрес вопроса внутри истории текущего входа.
type QuestionKey = (Uuid, Uuid);

/// Версия доступности списка, подтверждённая сервером.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct VoterSnapshot {
    revision: Option<u64>,            // Ревизия серверного состояния.
    closed: Option<bool>,             // Закрытие может прийти на той же ревизии.
    pub(super) after_vote_open: bool, // Право просмотра открытого опроса проверяется по вопросу.
}

/// Фиксирует серверное состояние, которому принадлежит отказ или список.
pub(super) fn voter_snapshot(payload: &Value) -> VoterSnapshot {
    let closed = payload
        .pointer("/_poll_state/is_closed")
        .and_then(Value::as_bool);
    VoterSnapshot {
        revision: revision(payload),
        closed,
        after_vote_open: closed == Some(false)
            && payload.get("results_visibility").and_then(Value::as_str) == Some("after_vote"),
    }
}

/// Отказы для всего опроса или отдельного вопроса, привязанные к версии состояния.
pub(super) type VoterDenials = HashMap<(Uuid, Option<Uuid>), VoterSnapshot>;

/// Проверяет отказы для размещения и для выбранного вопроса.
pub(super) fn voters_denied(
    denied: &VoterDenials,
    message: Uuid,
    question: Uuid,
    snapshot: VoterSnapshot,
) -> bool {
    denied.get(&(message, None)) == Some(&snapshot)
        || denied.get(&(message, Some(question))) == Some(&snapshot)
}

/// Ход голосования и ближайший срок в открытом окне.
#[derive(Default)]
pub(super) struct MessagePolls {
    pub(super) denied: Rc<VoterDenials>, // Опросы, по которым сервер уже отказал текущему входу.
    feedback: Rc<HashMap<QuestionKey, VoteFeedback>>, // Состояния по UUID сообщения и вопроса.
    deadline: Option<(DateTime<Utc>, Task<()>)>, // Таймер ближайшего срока, отменяется при закрытии окна.
}

/// Снимок обратной связи, с которым отрисовывается список.
#[derive(Clone)]
pub(super) struct PollControls {
    denied: Rc<VoterDenials>,  // Отказы сервера для текущего снимка.
    pub(super) can_vote: bool, // Архивный разговор разрешает только просмотр.
    conversation: WeakEntity<Conversation>, // Экран, которому передаётся действие.
    address: ConversationAddress, // Полный адрес исходного кадра, включая владельца и поколение.
    feedback: Rc<HashMap<QuestionKey, VoteFeedback>>, // Состояние из того же кадра.
}

impl PollControls {
    /// Читает участников из серверного снимка с учётом уже полученного отказа.
    pub(super) fn inspect(
        &self,
        id: Uuid,
        payload: &Value,
        option: PollOption,
    ) -> Option<PollOptionVoters> {
        if voters_denied(
            &self.denied,
            id,
            option.question_id,
            voter_snapshot(payload),
        ) {
            return None;
        }
        poll_option_voters(payload, option)
    }

    /// Передаёт действие экрану только пока открыт исходный разговор.
    pub(super) fn vote(
        &self,
        message: Uuid,
        vote: PollVote,
        revision: Option<u64>,
        app: &mut gpui::App,
    ) {
        let displayed = self.feedback(message, vote.question_id);
        let _ = self.conversation.update(app, |view, cx| {
            if view.address == self.address {
                view.vote_in_poll(message, vote, revision, displayed, cx);
            }
        });
    }

    /// Передаёт действие просмотра только экрану того же входа и разговора.
    pub(super) fn voters(
        &self,
        id: Uuid,
        option: Option<PollOption>,
        window: &mut gpui::Window,
        app: &mut gpui::App,
    ) {
        let _ = self.conversation.update(app, |view, cx| {
            if view.address == self.address {
                view.open_poll_voters(id, option, window, cx);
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

/// Возвращает ревизию, на которой отрисована команда выбора.
pub(super) fn revision(payload: &Value) -> Option<u64> {
    payload.pointer("/_poll_state/revision")?.as_u64()
}

/// Проверяет, что снимок относится к тому же вопросу.
fn poll_payload(row: &HistoryMessage, question: Uuid) -> Option<&Value> {
    let MessageBody::Poll(payload) = &row.body else {
        return None;
    };
    (payload.pointer("/questions/0/uuid").and_then(Value::as_str)
        == Some(question.to_string().as_str()))
    .then_some(payload)
}

/// Проверяет личный выбор из подтверждённого снимка.
fn confirms(payload: &Value, vote: PollVote) -> bool {
    if !payload
        .pointer("/_poll_state/my_votes")
        .is_some_and(Value::is_array)
    {
        return false;
    }
    let option = vote.option_id.to_string();
    my_options(payload, &vote.question_id.to_string())
        .iter()
        .any(|value| value.as_str() == Some(option.as_str()))
        == vote.selected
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
    pub(super) fn poll_inspection_available(&self) -> bool {
        self.has_access()
            && self.avatar_runtime.is_some()
            && self.address.route.scope.topic_id.is_some()
            && self.heading.native_markdown
            && self.heading.encrypted == Some(false)
            && !self.heading.direct
            && !self.message_selection.is_active()
    }

    /// Передаёт состояние окна и действия в отрисовку опросов.
    pub(super) fn poll_controls(&self, cx: &Context<Self>) -> Option<PollControls> {
        self.poll_inspection_available().then(|| PollControls {
            can_vote: !self.is_archived(),
            denied: self.message_polls.denied.clone(),
            conversation: cx.entity().downgrade(),
            address: self.address.clone(),
            feedback: self.message_polls.feedback.clone(),
        })
    }

    /// Находит подтверждённое размещение в истории или среди серверных квитанций.
    pub(super) fn poll_message(&self, id: Uuid) -> Option<&HistoryMessage> {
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
    fn vote_in_poll(
        &mut self,
        id: Uuid,
        clicked: PollVote,
        displayed_revision: Option<u64>,
        displayed: Option<VoteFeedback>,
        cx: &mut Context<Self>,
    ) {
        let key = (id, clicked.question_id);
        let current = self.message_polls.feedback.get(&key).copied();
        if !self.poll_inspection_available()
            || self.is_archived()
            || current != displayed
            || matches!(
                current,
                Some(VoteFeedback::Sending { .. } | VoteFeedback::Reading { .. })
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
        let Some(payload) = poll_payload(row, clicked.question_id) else {
            return;
        };
        if revision(payload) != displayed_revision {
            return;
        }
        // Повтор на том же варианте передаёт исходное намерение даже после обновления снимка.
        let vote = match current {
            Some(VoteFeedback::Failed(previous)) if previous.option_id == clicked.option_id => {
                previous
            }
            _ => clicked,
        };
        let question_id = vote.question_id.to_string();
        let option_id = vote.option_id.to_string();
        let own = my_options(payload, &question_id);
        if !supports_vote(payload)
            || !can_change_vote(payload, own)
            || !payload
                .pointer("/questions/0/options")
                .and_then(Value::as_array)
                .is_some_and(|options| {
                    options.iter().any(|option| {
                        option.get("uuid").and_then(Value::as_str) == Some(option_id.as_str())
                    })
                })
            || confirms(payload, vote)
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
        Rc::make_mut(&mut self.message_polls.feedback).insert(
            key,
            VoteFeedback::Sending {
                operation,
                vote,
                confirmed: false,
            },
        );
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
        let Some(VoteFeedback::Sending {
            operation: active,
            vote,
            confirmed,
        }) = self.message_polls.feedback.get(&key).copied()
        else {
            return;
        };
        if self.address != *address || active != operation {
            return;
        }
        let (id, question) = key;
        let payload = self
            .poll_message(id)
            .and_then(|row| poll_payload(row, question));
        let outcome = payload.map(|payload| {
            if success || confirmed || confirms(payload, vote) {
                VoteFeedback::Reading {
                    vote,
                    previous: self.active.map(|flight| flight.id),
                }
            } else {
                VoteFeedback::Failed(vote)
            }
        });
        let feedback = Rc::make_mut(&mut self.message_polls.feedback);
        if let Some(outcome) = outcome {
            feedback.insert(key, outcome);
        } else {
            feedback.remove(&key);
            return;
        }
        // Перечитываем локальное окно, куда Core записал подтверждение и события Sync.
        self.queue_read(cx);
        self.viewport.invalidate_row_height(id);
        cx.notify();
    }

    /// Снимает ожидание после завершения чтения, начатого после подтверждения Core.
    pub(super) fn finish_poll_read(&mut self, completed: Uuid) {
        Rc::make_mut(&mut self.message_polls.feedback).retain(|&(id, _), feedback| {
            if matches!(feedback, VoteFeedback::Reading { previous, .. } if *previous != Some(completed)) {
                self.viewport.invalidate_row_height(id);
                false
            } else {
                true
            }
        });
    }

    /// Сверяет запросы с подтверждёнными личными ответами и убирает ошибки ушедших строк.
    pub(super) fn reconcile_poll_votes(&mut self) {
        let State::Ready(history) = &self.state else {
            return;
        };
        let scope = self.address.route.scope;
        Rc::make_mut(&mut self.message_polls.feedback).retain(|&(id, question), feedback| {
            let payload = history
                .messages
                .iter()
                .chain(&self.viewport.sent)
                .find(|row| {
                    row.id == id
                        && row.stream_id == scope.stream_id
                        && Some(row.topic_id) == scope.topic_id
                })
                .and_then(|row| poll_payload(row, question));
            match feedback {
                VoteFeedback::Sending {
                    vote, confirmed, ..
                } => {
                    // Более поздний выбор с другого устройства не отменяет факт подтверждения.
                    *confirmed |= payload.is_some_and(|payload| confirms(payload, *vote));
                    true
                }
                VoteFeedback::Reading { vote, .. } | VoteFeedback::Failed(vote) => {
                    let keep = match payload {
                        Some(payload) => !confirms(payload, *vote),
                        None => matches!(feedback, VoteFeedback::Reading { .. }),
                    };
                    if !keep {
                        self.viewport.invalidate_row_height(id);
                    }
                    keep
                }
            }
        });
    }

    /// Проверяет актуальную ошибку в тесте окна.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_poll_vote_failed(&self, id: Uuid) -> bool {
        self.message_polls
            .feedback
            .iter()
            .any(|(&(message, _), feedback)| {
                id == message && matches!(feedback, VoteFeedback::Failed(_))
            })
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
                        VoteFeedback::Sending { .. } | VoteFeedback::Reading { .. }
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
                    view.reconcile_poll_voters(cx);
                    cx.notify();
                });
            });
            (date, task)
        });
    }
}

//! Связывает команды экрана с подтверждёнными строками истории и действиями Core.

use tokio::sync::oneshot;
use workspace_core::{
    messenger::{
        history::OpenHistoryError,
        message_actions::{DeleteError, MessageTarget, PlainEditError, history_delete_target},
        reactions::{ReactionError, ReactionToggle},
        send::{DirectSendError, SendError},
    },
    runtime::SourceError,
    storage::{HistoryMessage, MessageReaction},
    sync::SyncError,
};

use super::{
    MobileHistoryDelivery, MobileHistoryError, MobileHistoryRow, MobileHistoryStatus, Worker,
};

/// Число реакций по одному эмодзи и выбор текущего пользователя.
#[derive(uniffi::Record, Clone, Eq, PartialEq)]
pub struct MobileMessageReaction {
    pub emoji: String,              // Имя эмодзи, с которым Core переключает реакцию.
    pub count: u32,                 // Число пользователей с этой реакцией.
    pub is_own: bool,               // Текущий пользователь поставил реакцию.
    pub users: Option<Vec<String>>, // UUID участников, если сервер передал список.
}

impl From<&MessageReaction> for MobileMessageReaction {
    /// Переносит уже проверенный счётчик Core в снимок экрана.
    fn from(reaction: &MessageReaction) -> Self {
        Self {
            emoji: reaction.emoji.clone(),
            count: reaction.count,
            is_own: reaction.is_own,
            users: reaction
                .users
                .as_ref()
                .map(|users| users.iter().map(ToString::to_string).collect()),
        }
    }
}

/// Страница голосовавших за вариант.
#[derive(uniffi::Record)]
pub struct MobilePollVoters {
    pub ids: Vec<String>,     // Имена участников или UUID при отсутствии профиля.
    pub next: Option<String>, // Курсор следующей страницы.
}

/// Результат подтверждённого переключения реакции текущего пользователя.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileReactionToggle {
    Added,   // Сервер подтвердил добавление.
    Removed, // Сервер подтвердил снятие.
}

/// Действие над сообщением, ожидающее в рабочем потоке открытой истории.
pub(super) enum MessageAction {
    JoinCall {
        message_id: String, // UUID приглашения из открытой истории.
        reply: oneshot::Sender<Result<String, MobileHistoryError>>, // Проверенный адрес комнаты.
    },
    SetStar {
        message_id: String,                                     // UUID строки.
        starred: bool,                                          // Желаемая личная отметка.
        reply: oneshot::Sender<Result<(), MobileHistoryError>>, // Итог операции.
    },
    CopyLink {
        message_id: String, // UUID подтверждённой строки.
        reply: oneshot::Sender<Result<String, MobileHistoryError>>, // Проверенный веб-адрес.
    },
    OpenQuote {
        source_id: String,         // Публичный UUID оригинала.
        quoted_id: Option<String>, // Подтверждённая строка с цитатой. None для композера.
        reply: oneshot::Sender<Result<MobileHistoryRow, MobileHistoryError>>, // Подтверждённый оригинал.
    },
    PollVoters {
        message_id: String,     // UUID опроса.
        question: String,       // UUID вопроса.
        option: String,         // UUID варианта.
        marker: Option<String>, // Продолжение списка.
        reply: oneshot::Sender<Result<MobilePollVoters, MobileHistoryError>>, // Страница.
    },
    VotePoll {
        message_id: String,                                     // UUID опроса.
        question: String,                                       // UUID вопроса.
        option: String,                                         // UUID варианта.
        selected: bool,                                         // Желаемый выбор.
        reply: oneshot::Sender<Result<(), MobileHistoryError>>, // Итог.
    },
    ToggleReaction {
        message_id: String, // Публичный UUID строки из снимка.
        emoji: String,      // Ключ эмодзи для Core.
        reply: oneshot::Sender<Result<MobileReactionToggle, MobileHistoryError>>, // Подтверждение Core.
    },
    Delete {
        message_id: String, // Публичный UUID строки из подтверждения.
        reply: oneshot::Sender<Result<(), MobileHistoryError>>, // Итог Core без изменения снимка.
    },
    EditText {
        message_id: String,                  // Публичный UUID строки из снимка.
        expected_body: String,               // Текст, который открыл редактор.
        expected_updated_at: Option<String>, // Версия правки из открытого снимка.
        markdown: String,                    // Новый открытый текст.
        reply: oneshot::Sender<Result<(), MobileHistoryError>>, // Подтверждение Core.
    },
}

impl Worker {
    /// Ищет только показанную серверную строку этого окна и перечитывает её из Core.
    pub(super) fn message_action_target(
        &self,
        id: &str,
    ) -> Result<(MessageTarget, HistoryMessage), MobileHistoryError> {
        let address = &self.address;
        address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let message_id = id.parse().map_err(|_| MobileHistoryError::InvalidMessage)?;
        let snapshot = self.updates.borrow();
        if snapshot.status != MobileHistoryStatus::Ready
            || !snapshot
                .rows
                .iter()
                .any(|row| row.id == id && row.delivery == MobileHistoryDelivery::Confirmed)
        {
            return Err(MobileHistoryError::MessageUnavailable);
        }
        drop(snapshot);
        let window = self
            .window
            .as_ref()
            .ok_or(MobileHistoryError::MessageUnavailable)?;
        let sync = &self.services.sync;
        let window = sync
            .refresh_history_window(&address.owner, address.generation, address.scope, window.id)
            .map_err(sync_action_error)?
            .ok_or(MobileHistoryError::MessageUnavailable)?;
        let message =
            if let Some(message) = window.messages.into_iter().find(|row| row.id == message_id) {
                Some(message)
            } else if self.known_outgoing.contains(id) {
                // Подтверждённая исходящая строка может быть добавлена за краем окна.
                sync.confirmed_outgoing(
                    &address.owner,
                    address.generation,
                    address.scope,
                    &[message_id],
                )
                .map_err(sync_action_error)?
                .into_iter()
                .next()
            } else {
                None
            };
        let message = message
            .filter(|row| {
                row.body.markdown().is_some()
                    || matches!(row.body, workspace_core::storage::MessageBody::Poll(_))
            })
            .ok_or(MobileHistoryError::MessageUnavailable)?;
        let target = MessageTarget {
            scope: address.scope,
            topic_id: message.topic_id,
            message_id,
        };
        Ok((target, message))
    }

    /// Выполняет одно действие и возвращает точный итог владельцу открытого окна.
    pub(super) async fn apply_message_action(&self, action: MessageAction) {
        match action {
            MessageAction::JoinCall { message_id, reply } => {
                let result = async {
                    let (_, message) = self.message_action_target(&message_id)?;
                    let call = self
                        .services
                        .source
                        .confirm_plain_jitsi_join(
                            &self.services.sync,
                            &self.address.owner,
                            self.address.generation,
                            self.address.scope,
                            &message,
                        )
                        .await
                        .map_err(|_| MobileHistoryError::MessageUnavailable)?;
                    call.with_url(|url| url.to_owned())
                        .ok_or(MobileHistoryError::SessionUnavailable)
                }
                .await;
                let _ = reply.send(result);
            }
            MessageAction::SetStar {
                message_id,
                starred,
                reply,
            } => {
                let result = async {
                    let (target, _) = self.message_action_target(&message_id)?;
                    self.services
                        .source
                        .set_message_star(
                            &self.auth,
                            &self.services.sync,
                            &self.address.owner,
                            self.address.generation,
                            target,
                            starred,
                        )
                        .await
                        .map_err(|_| MobileHistoryError::MessageUnavailable)
                }
                .await;
                let _ = reply.send(result);
            }
            MessageAction::CopyLink { message_id, reply } => {
                let result = self.copy_link(&message_id);
                let _ = reply.send(result);
            }
            MessageAction::OpenQuote {
                source_id,
                quoted_id,
                reply,
            } => {
                if !reply.is_closed() {
                    let result = self.open_quote(&source_id, quoted_id.as_deref()).await;
                    let _ = reply.send(result);
                }
            }
            MessageAction::PollVoters {
                message_id,
                question,
                option,
                marker,
                reply,
            } => {
                let result = async {
                    let (target, row) = self.message_action_target(&message_id)?;
                    if !matches!(row.body, workspace_core::storage::MessageBody::Poll(_)) {
                        return Err(MobileHistoryError::MessageUnavailable);
                    }
                    let parse = |value: &str| {
                        value
                            .parse()
                            .map_err(|_| MobileHistoryError::MessageUnavailable)
                    };
                    let option = workspace_core::messenger::message_actions::PollOption {
                        question_id: parse(&question)?,
                        option_id: parse(&option)?,
                    };
                    let page = self
                        .services
                        .source
                        .poll_voters(
                            &self.services.sync,
                            &self.address.owner,
                            self.address.generation,
                            target,
                            workspace_core::messenger::message_actions::PollVotersQuery {
                                option,
                                page_marker: marker.as_deref().map(parse).transpose()?,
                                limit: None,
                            },
                        )
                        .await
                        .map_err(|_| MobileHistoryError::MessageUnavailable)?;
                    let mut names = Vec::with_capacity(page.voter_ids.len());
                    for id in page.voter_ids {
                        let profile = self
                            .services
                            .source
                            .reference_user_profile(
                                &self.services.sync,
                                &self.address.owner,
                                self.address.generation,
                                id,
                            )
                            .await
                            .ok()
                            .flatten();
                        names.push(
                            profile
                                .map(|profile| profile.display_name)
                                .filter(|name| !name.trim().is_empty())
                                .map_or_else(|| id.to_string(), |name| format!("{name} · {id}")),
                        );
                    }
                    Ok(MobilePollVoters {
                        ids: names,
                        next: page.next_page_marker.map(|id| id.to_string()),
                    })
                }
                .await;
                let _ = reply.send(result);
            }
            MessageAction::VotePoll {
                message_id,
                question,
                option,
                selected,
                reply,
            } => {
                let result = async {
                    let (target, row) = self.message_action_target(&message_id)?;
                    if !matches!(row.body, workspace_core::storage::MessageBody::Poll(_)) {
                        return Err(MobileHistoryError::MessageUnavailable);
                    }
                    let question_id = question
                        .parse()
                        .map_err(|_| MobileHistoryError::MessageUnavailable)?;
                    let option_id = option
                        .parse()
                        .map_err(|_| MobileHistoryError::MessageUnavailable)?;
                    self.services
                        .source
                        .vote_in_poll(
                            &self.services.sync,
                            &self.address.owner,
                            self.address.generation,
                            target,
                            workspace_core::messenger::message_actions::PollVote {
                                question_id,
                                option_id,
                                selected,
                            },
                        )
                        .await
                        .map_err(|_| MobileHistoryError::MessageUnavailable)
                }
                .await;
                let _ = reply.send(result);
            }
            MessageAction::ToggleReaction {
                message_id,
                emoji,
                reply,
            } => {
                let result = self.toggle_reaction(&message_id, &emoji).await;
                let _ = reply.send(result);
            }
            MessageAction::Delete { message_id, reply } => {
                if reply.is_closed() {
                    return;
                }
                let result = self.delete_message(&message_id).await;
                log::debug!(
                    "mobile_history event=message_delete_completed message_id={message_id} result={result:?}"
                );
                let _ = reply.send(result);
            }
            MessageAction::EditText {
                message_id,
                expected_body,
                expected_updated_at,
                markdown,
                reply,
            } => {
                let result = self
                    .edit_text(
                        &message_id,
                        &expected_body,
                        expected_updated_at.as_deref(),
                        &markdown,
                    )
                    .await;
                let _ = reply.send(result);
            }
        }
    }

    /// Строит ссылку только для текущей открытой нативной строки.
    fn copy_link(&self, id: &str) -> Result<String, MobileHistoryError> {
        let (_, row) = self.message_action_target(id)?;
        if row.metadata.native_source == Some(false)
            || !self.deletion_supported()
            || *self.read_closed.borrow()
            || self.visibility.borrow().is_none()
        {
            return Err(MobileHistoryError::MessageUnavailable);
        }
        workspace_core::messenger::references::message_permalink(&self.address.owner, row.id)
            .ok_or(MobileHistoryError::MessageUnavailable)
    }

    /// Переключает реакцию штатной операцией Core для фактической темы сообщения.
    async fn toggle_reaction(
        &self,
        id: &str,
        emoji: &str,
    ) -> Result<MobileReactionToggle, MobileHistoryError> {
        let (target, _) = self.message_action_target(id)?;
        let address = &self.address;
        self.services
            .source
            .toggle_markdown_message_reaction(
                &self.auth,
                &self.services.sync,
                &address.owner,
                address.generation,
                target,
                emoji,
            )
            .await
            .map(|result| match result {
                ReactionToggle::Added => MobileReactionToggle::Added,
                ReactionToggle::Removed => MobileReactionToggle::Removed,
            })
            .map_err(|error| match error {
                ReactionError::Auth(_) => MobileHistoryError::SessionUnavailable,
                ReactionError::History(error) => history_action_error(error),
                ReactionError::Pending => MobileHistoryError::ActionBusy,
                ReactionError::InvalidInput => MobileHistoryError::MessageUnavailable,
                ReactionError::Rejected(403 | 404) => MobileHistoryError::MessageUnavailable,
                _ => MobileHistoryError::ActionFailed,
            })
    }

    /// Разрешает удаление только в нативном разговоре из активного каталога Core.
    pub(super) fn deletion_supported(&self) -> bool {
        let address = &self.address;
        self.services
            .folders
            .snapshot(&self.auth, &address.owner, address.generation)
            .is_ok_and(|snapshot| {
                snapshot.chats.iter().any(|chat| {
                    chat.id == address.scope.stream_id
                        && chat.metadata.native_markdown
                        && (address.scope.topic_id.is_some() || chat.direct)
                })
            })
    }

    /// Проверяет подтверждённую строку ещё раз и передаёт удаление в Core.
    async fn delete_message(&self, id: &str) -> Result<(), MobileHistoryError> {
        let (_, row) = self.message_action_target(id)?;
        if !self.deletion_supported() {
            return Err(MobileHistoryError::MessageUnavailable);
        }
        let address = &self.address;
        let target = history_delete_target(&address.owner, address.scope, &row)
            .ok_or(MobileHistoryError::MessageUnavailable)?;
        let result = self
            .services
            .source
            .delete_history_message(
                &self.auth,
                &address.owner,
                address.generation,
                target,
                || {
                    !*self.read_closed.borrow()
                        && self.visibility.borrow().is_some()
                        && self.deletion_supported()
                        && self.message_action_target(id).is_ok_and(|(current, row)| {
                            current == target
                                && history_delete_target(&address.owner, address.scope, &row)
                                    == Some(target)
                        })
                },
            )
            .await;
        address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if *self.read_closed.borrow() {
            return Err(MobileHistoryError::Closed);
        }
        if !address.visible(&self.auth) || self.visibility.borrow().is_none() {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        result.map_err(|error| match error {
            DeleteError::Auth(_) => MobileHistoryError::SessionUnavailable,
            DeleteError::AccessLost => MobileHistoryError::ConversationUnavailable,
            DeleteError::Forbidden | DeleteError::Source(SourceError::Forbidden) => {
                MobileHistoryError::DeleteForbidden
            }
            DeleteError::Unknown | DeleteError::AwaitingHistory => {
                MobileHistoryError::ActionUnconfirmed
            }
            DeleteError::Rejected(_) | DeleteError::MutationRejected | DeleteError::Source(_) => {
                MobileHistoryError::ActionFailed
            }
            _ => MobileHistoryError::MessageUnavailable,
        })
    }

    /// Сверяет версию видимого редактора и передаёт исходник операции Core.
    async fn edit_text(
        &self,
        id: &str,
        expected_body: &str,
        expected_updated_at: Option<&str>,
        markdown: &str,
    ) -> Result<(), MobileHistoryError> {
        let (target, expected) = self.message_action_target(id)?;
        if expected.body.markdown() != Some(expected_body)
            || expected
                .metadata
                .updated_at
                .as_ref()
                .map(|time| time.as_str())
                != expected_updated_at
        {
            return Err(MobileHistoryError::StaleMessage);
        }
        let address = &self.address;
        self.services
            .source
            .edit_plain_message(
                &self.services.sync,
                &address.owner,
                address.generation,
                target,
                &expected,
                markdown,
            )
            .await
            .map_err(|error| match error {
                PlainEditError::Auth(_) | PlainEditError::Target(DirectSendError::Auth(_)) => {
                    MobileHistoryError::SessionUnavailable
                }
                PlainEditError::Unavailable
                | PlainEditError::Target(
                    DirectSendError::EncryptionUnavailable | DirectSendError::TopicClosed,
                ) => MobileHistoryError::EditUnavailable,
                PlainEditError::Target(
                    DirectSendError::AccessLost | DirectSendError::TopicUnavailable,
                ) => MobileHistoryError::ConversationUnavailable,
                PlainEditError::Stale => MobileHistoryError::StaleMessage,
                PlainEditError::InvalidText => MobileHistoryError::InvalidMessage,
                PlainEditError::History(error) => history_action_error(error),
                PlainEditError::Send(SendError::Unknown) => MobileHistoryError::ActionUnconfirmed,
                PlainEditError::Send(SendError::Rejected(403 | 404)) => {
                    MobileHistoryError::MessageUnavailable
                }
                PlainEditError::Sync(error) => sync_action_error(error),
                _ => MobileHistoryError::ActionFailed,
            })
    }
}

/// Сохраняет границу потерянной сессии из локального чтения Core.
fn sync_action_error(error: SyncError) -> MobileHistoryError {
    match error {
        SyncError::Auth(_) => MobileHistoryError::SessionUnavailable,
        _ => MobileHistoryError::ActionFailed,
    }
}

/// Переводит отказ Core в состояние самой строки или её разговора.
fn history_action_error(error: OpenHistoryError) -> MobileHistoryError {
    match error {
        OpenHistoryError::Auth(_) => MobileHistoryError::SessionUnavailable,
        OpenHistoryError::AccessLost => MobileHistoryError::ConversationUnavailable,
        OpenHistoryError::MessageMissing | OpenHistoryError::StaleWindow => {
            MobileHistoryError::MessageUnavailable
        }
        _ => MobileHistoryError::ActionFailed,
    }
}

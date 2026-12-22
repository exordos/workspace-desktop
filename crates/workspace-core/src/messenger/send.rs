//! Отправляет подготовленный снимок сообщения одной попыткой и возвращает результат для сверки.

use std::collections::HashSet;

use serde_json::{Value, json};
use thiserror::Error;
use uuid::Uuid;

use crate::{
    auth::{AuthError, Service},
    context::{OwnerContext, SessionGeneration},
    runtime::SourceError,
    storage::{
        DraftAccess, DraftOpening, DraftScope, HistoryMessage, HistoryScope, PreparedSend,
        StorageError,
    },
    sync::{Sync, SyncError},
};

use super::{MessengerSource, history::OpenHistoryError};

/// Вид проверенного источника Markdown.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum MarkdownOrigin {
    Native,   // Нативный чат явно подтверждён сервером.
    External, // Сервер явно указал внешний источник и владельца.
    Unknown,  // Старый ответ разрешает обычную отправку, происхождение не доказано.
}

/// Проверенный адрес обычной отправки со сведениями об источнике.
#[derive(Clone)]
pub struct PlainSendTarget {
    owner: OwnerContext,           // Пользователь и проект ответа.
    generation: SessionGeneration, // Вход, который получил подтверждение.
    scope: DraftScope,             // Точная серверная тема записи.
    origin: MarkdownOrigin,        // Доступность защиты фрагментов или буквальных маркеров.
    poll_allowed: bool, // Нативный незашифрованный канал; не личка и не внешний источник.
}

/// Неизменный poll payload и адрес, сохранённые для первой отправки и повтора.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreparedPoll {
    pub(super) canonical_id: Uuid, // UUID, который повторная попытка обязана использовать снова.
    pub(super) public_id: Uuid,    // Ожидаемый UUID размещения в истории.
    pub(super) stream_id: Uuid,    // Разговор, выбранный при подготовке.
    pub(super) topic_id: Uuid,     // Тема, выбранная при подготовке.
    pub(super) payload: Value,     // Полное тело опроса без изменяемого poll_state.
    owner: OwnerContext,           // Владелец, которому принадлежит отправка.
    generation: SessionGeneration, // Поколение входа, которому принадлежит отправка.
}

impl PreparedPoll {
    /// Максимальное число сохраняемых вариантов одного вопроса.
    pub const MAX_OPTIONS: usize = 20;

    /// Готовит анонимный опрос с одним вопросом и сохраняет порядок заполненных вариантов.
    pub fn simple(
        owner: OwnerContext,
        generation: SessionGeneration,
        stream_id: Uuid,
        topic_id: Uuid,
        question: &str,
        options: &[&str],
    ) -> Option<Self> {
        let question = question.trim();
        let options: Vec<_> = Self::filled_options(options)
            .take(Self::MAX_OPTIONS + 1)
            .collect();
        let mut unique_options = HashSet::with_capacity(options.len());
        if stream_id.is_nil()
            || topic_id.is_nil()
            || question.is_empty()
            || question.chars().count() > 1000
            || !(2..=Self::MAX_OPTIONS).contains(&options.len())
            || options.iter().any(|option| {
                option.chars().count() > 200 || !unique_options.insert(option.to_lowercase())
            })
        {
            return None;
        }
        let options: Vec<_> = options
            .into_iter()
            .map(|option| json!({"uuid": Uuid::new_v4(), "text": option}))
            .collect();
        let payload = json!({
            "kind": "poll",
            "questions": [{
                "uuid": Uuid::new_v4(),
                "text": question,
                "options": options,
                "correct_option_uuids": []
            }],
            "multiple_answers": false,
            "is_anonymous": true,
            "allow_revote": false,
            "results_visibility": "always",
            "allow_adding_options": false,
            "closes_at": null
        });
        let canonical_id = Uuid::new_v4();
        Some(Self {
            canonical_id,
            public_id: Uuid::new_v5(&topic_id, canonical_id.to_string().as_bytes()),
            stream_id,
            topic_id,
            payload,
            owner,
            generation,
        })
    }

    /// Проверяет, совпадает ли текущий ввод с сохранённым снимком для повтора.
    pub fn matches_form(&self, question: &str, options: &[&str]) -> bool {
        let saved_question = &self.payload["questions"][0];
        saved_question["text"].as_str() == Some(question.trim())
            && saved_question["options"]
                .as_array()
                .is_some_and(|saved_options| {
                    saved_options
                        .iter()
                        .map(|option| option["text"].as_str())
                        .eq(Self::filled_options(options).map(Some))
                })
    }

    /// Убирает пробелы по краям и пропускает пустые строки для отправки и повтора.
    fn filled_options<'a>(options: &'a [&str]) -> impl Iterator<Item = &'a str> {
        options
            .iter()
            .map(|option| option.trim())
            .filter(|option| !option.is_empty())
    }

    /// Возвращает стрим снимка.
    pub fn stream_id(&self) -> Uuid {
        self.stream_id
    }

    /// Возвращает тему снимка.
    pub fn topic_id(&self) -> Uuid {
        self.topic_id
    }
}

impl PlainSendTarget {
    /// Возвращает проверенную тему записи.
    pub fn topic_id(&self) -> Uuid {
        self.scope.topic_id
    }

    /// Разрешает ввод с защищёнными диапазонами в подтверждённом нативном чате.
    pub fn fragments_allowed(&self) -> bool {
        self.origin == MarkdownOrigin::Native
    }

    /// Сохраняет значение маркера как обычного текста у подтверждённого внешнего провайдера.
    pub fn literal_markers_allowed(&self) -> bool {
        self.origin == MarkdownOrigin::External
    }

    /// Возвращает, можно ли создавать опрос в подтверждённом нативном канале.
    pub fn poll_allowed(&self) -> bool {
        self.poll_allowed
    }

    /// Проверяет, что разрешение относится к переданному владельцу, входу и теме.
    pub(crate) fn address(&self) -> (&OwnerContext, SessionGeneration, DraftScope) {
        (&self.owner, self.generation, self.scope)
    }
}

/// Подтверждённое сетевое назначение для записи с проверкой локального доступа.
#[derive(Clone)]
pub struct CurrentPlainSendTarget {
    target: PlainSendTarget, // Вход, точная тема и происхождение Markdown.
    access: DraftAccess,     // Версия отзыва точной темы для транзакции очереди.
}

impl CurrentPlainSendTarget {
    /// Проверяет, разрешено ли создание опроса в точной теме.
    pub fn poll_allowed(&self) -> bool {
        self.target.poll_allowed()
    }

    /// Сообщает, поддерживает ли точная тема внутренние цитаты Workspace.
    pub fn supports_reply(&self) -> bool {
        !self.target.literal_markers_allowed()
    }

    /// Возвращает точную тему, включая разрешённую тему личного чата.
    pub fn history_scope(&self) -> HistoryScope {
        HistoryScope {
            stream_id: self.target.scope.stream_id,
            topic_id: Some(self.target.scope.topic_id),
        }
    }

    /// Сверяет точную тему, допустимость буквальных маркеров и версию доступа.
    pub fn same_destination(&self, frozen: &Self) -> bool {
        self.target.address() == frozen.target.address()
            && self.target.literal_markers_allowed() == frozen.target.literal_markers_allowed()
            && self.access == frozen.access
    }

    /// Передаёт хранилищу подтверждённое назначение и версию доступа.
    pub(crate) fn parts(&self) -> (&PlainSendTarget, &DraftAccess) {
        (&self.target, &self.access)
    }
}

/// Версия доступа до REST. В личке точную тему ещё нужно узнать у сервера.
enum SendAccessOpening {
    Exact(DraftAccess),   // Для канала тема уже известна.
    Direct(DraftOpening), // Для лички учитываем отзыв любой темы до ответа сервера.
}

impl From<SyncError> for DirectSendError {
    /// Превращает локальный отказ в результат проверки назначения.
    fn from(error: SyncError) -> Self {
        match error {
            SyncError::Auth(error) => Self::Auth(error),
            SyncError::Storage(StorageError::StaleDraftAccess) => Self::AccessLost,
            SyncError::Storage(_) => Self::Source(SourceError::Temporary),
        }
    }
}

/// Причина, по которой нельзя подготовить открытый текст для разговора.
#[derive(Debug, Error)]
pub enum DirectSendError {
    #[error("the conversation or topic is unavailable")]
    AccessLost, // Личка или тема недоступна владельцу.
    #[error("the server did not allow unencrypted messages")]
    EncryptionUnavailable, // Состояние шифрования неизвестно или шифрование включено.
    #[error("the server did not provide a valid send topic")]
    TopicUnavailable, // Личный стрим не объявил пригодную тему для записи.
    #[error("the topic is closed for sending")]
    TopicClosed, // Тема разговора завершена.
    #[error(transparent)]
    Auth(#[from] AuthError), // Поколение сессии изменилось или не удалось получить токен.
    #[error(transparent)]
    Source(#[from] SourceError), // Запрос к мессенджеру не завершился корректно.
}

impl From<OpenHistoryError> for DirectSendError {
    /// Переиспользует результат проверки доступа, общей с открытием истории.
    fn from(error: OpenHistoryError) -> Self {
        match error {
            OpenHistoryError::AccessLost => Self::AccessLost,
            OpenHistoryError::Auth(error) => Self::Auth(error),
            OpenHistoryError::Source(error) => Self::Source(error),
            _ => Self::Source(SourceError::InvalidResponse),
        }
    }
}

/// Результат попытки, который определяет дальнейшую сверку очереди.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SendError {
    #[error("invalid prepared message or server origin")]
    InvalidInput, // Запрос не был отправлен: адрес или идентификаторы неверны.
    #[error("encrypted message key is unavailable for sending")]
    EncryptionUnavailable, // Снимок ещё не отправили, локальный ключ недоступен.
    #[error("server rejected the request with HTTP {0}")]
    Rejected(u16), // Получен однозначный отказ API с указанным HTTP-статусом.
    #[error("delivery outcome is unknown")]
    Unknown, // Сервер мог принять запрос; требуется сверка, а не автоматический повтор.
}

impl MessengerSource {
    /// Повторно разрешает нативную открытую тему и отправляет неизменный снимок опроса.
    pub async fn post_prepared_poll(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        snapshot: &PreparedPoll,
    ) -> Result<HistoryMessage, SendError> {
        if snapshot.owner != *owner || snapshot.generation != generation {
            return Err(SendError::InvalidInput);
        }
        let target = self
            .resolve_plain_send(
                sync,
                owner,
                generation,
                HistoryScope {
                    stream_id: snapshot.stream_id,
                    topic_id: Some(snapshot.topic_id),
                },
            )
            .await
            .map_err(|_| SendError::InvalidInput)?;
        if target.topic_id() != snapshot.topic_id || !target.poll_allowed() {
            return Err(SendError::InvalidInput);
        }
        let auth = sync.auth();
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await
            .map_err(|_| SendError::InvalidInput)?;
        let local_generation = sync
            .prepare_poll_creation(owner, generation)
            .map_err(|_| SendError::InvalidInput)?;
        let result = self
            .rest
            .post_poll(&auth, owner, generation, &token, snapshot)
            .await;
        auth.with_active_generation(owner, generation, || ())
            .map_err(|_| SendError::Unknown)?;
        sync.confirm_poll_creation(owner, generation, local_generation, &result?)
            .map_err(|_| SendError::Unknown)?
            .ok_or(SendError::Unknown)
    }

    /// Подтверждает обычную цель и происхождение Markdown одним запросом уже нужных данных.
    pub async fn resolve_plain_send(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
    ) -> Result<PlainSendTarget, DirectSendError> {
        let auth = sync.auth();
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let resolved = if let Some(topic_id) = scope.topic_id {
            self.rest
                .check_markdown_topic(owner, &token, scope.stream_id, topic_id, false)
                .await
                .map(|(origin, poll_allowed)| (topic_id, origin, poll_allowed))
        } else {
            self.rest
                .direct_markdown_target(owner, &token, scope.stream_id)
                .await
                .map(|(topic_id, origin)| (topic_id, origin, false))
        };
        let (topic_id, origin, poll_allowed) = resolved?;
        auth.with_active_generation(owner, generation, || ())?;
        Ok(PlainSendTarget {
            owner: owner.clone(),
            generation,
            scope: DraftScope {
                stream_id: scope.stream_id,
                topic_id,
            },
            origin,
            poll_allowed,
        })
    }

    /// Проверяет назначение для записи, учитывая отзывы Core, пришедшие во время REST.
    pub async fn resolve_current_plain_send(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        scope: HistoryScope,
    ) -> Result<CurrentPlainSendTarget, DirectSendError> {
        let auth = sync.auth();
        let storage = sync.storage();
        let opening = auth
            .with_active_generation(owner, generation, || match scope.topic_id {
                Some(topic_id) => storage
                    .prepare_draft_access(
                        owner,
                        DraftScope {
                            stream_id: scope.stream_id,
                            topic_id,
                        },
                    )
                    .map(SendAccessOpening::Exact),
                None => storage
                    .prepare_draft_opening(owner, scope.stream_id)
                    .map(SendAccessOpening::Direct),
            })?
            .map_err(SyncError::from)?;
        let target = self
            .resolve_plain_send(sync, owner, generation, scope)
            .await?;
        let access = auth
            .with_active_generation(owner, generation, || match opening {
                SendAccessOpening::Exact(access) => {
                    let current = storage.prepare_draft_access(owner, target.scope)?;
                    if current != access {
                        return Err(StorageError::StaleDraftAccess);
                    }
                    Ok(access)
                }
                SendAccessOpening::Direct(opening) => {
                    storage.finish_draft_opening(owner, opening, target.scope)
                }
            })?
            .map_err(SyncError::from)?;
        Ok(CurrentPlainSendTarget { target, access })
    }

    /// Возвращает явную тему лички из подтверждённого ответа для того же поколения.
    pub async fn resolve_direct_send(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        stream_id: Uuid,
    ) -> Result<Uuid, DirectSendError> {
        let auth = sync.auth();
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let topic = self.rest.direct_send_topic(owner, &token, stream_id).await;
        auth.with_active_generation(owner, generation, || ())?;
        topic
    }

    /// Подтверждает явную тему разговора для редактора или очереди отправки.
    pub async fn check_topic_send(
        &self,
        sync: &Sync,
        owner: &OwnerContext,
        generation: SessionGeneration,
        stream_id: Uuid,
        topic_id: Uuid,
    ) -> Result<(), DirectSendError> {
        let auth = sync.auth();
        let token = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let result = self
            .rest
            .check_send_topic(owner, &token, stream_id, topic_id, false)
            .await;
        auth.with_active_generation(owner, generation, || ())?;
        result
    }

    /// Ищет подтверждение доставки по публичному UUID, не изменяя очередь.
    pub async fn lookup_prepared_message(
        &self,
        owner: &OwnerContext,
        token: &str,
        snapshot: &PreparedSend,
    ) -> Result<HistoryMessage, SendError> {
        self.rest.lookup_prepared(owner, token, snapshot).await
    }

    /// Отправляет снимок с переданным токеном без повторов и без изменения очереди.
    pub async fn post_prepared_message(
        &self,
        owner: &OwnerContext,
        token: &str,
        snapshot: &PreparedSend,
    ) -> Result<HistoryMessage, SendError> {
        self.authorize_outbox_dispatch(owner, snapshot, || ())
            .map_err(|_| SendError::EncryptionUnavailable)?;
        self.rest.post_prepared(owner, token, snapshot).await
    }
}

#[cfg(test)]
mod poll_tests {
    use super::PreparedPoll;
    use crate::context::{AccountId, OwnerContext, SessionGeneration};
    use uuid::Uuid;

    /// Создаёт владельца для проверки снимка.
    fn owner() -> OwnerContext {
        OwnerContext {
            account_id: AccountId("poll-test".into()),
            server: "https://workspace.test".into(),
            organization_id: "org".into(),
            project_id: "project".into(),
            user_id: Uuid::from_u128(1).to_string(),
        }
    }

    /// Проверяет порядок и неизменность снимка для повтора при пустых строках.
    #[test]
    fn simple_poll_keeps_order_and_matches_the_effective_form_for_retry() {
        let stream = Uuid::new_v4();
        let topic = Uuid::new_v4();
        let prepared = PreparedPoll::simple(
            owner(),
            SessionGeneration(1),
            stream,
            topic,
            " Время? ",
            &[" Утром", " \t", "Днём", "Вечером "],
        )
        .expect("заполненная форма должна подготовиться");
        let retry = prepared.clone();
        assert_eq!(retry.canonical_id, prepared.canonical_id);
        assert_eq!(retry.public_id, prepared.public_id);
        assert_eq!(retry.payload, prepared.payload);
        assert_eq!(prepared.payload["kind"], "poll");
        assert_eq!(prepared.payload["multiple_answers"], false);
        assert_eq!(prepared.payload["is_anonymous"], true);
        let question = &prepared.payload["questions"][0];
        assert_eq!(question["text"], "Время?");
        let options = question["options"].as_array().expect("массив вариантов");
        assert_eq!(
            options
                .iter()
                .map(|option| option["text"].as_str().expect("текст варианта"))
                .collect::<Vec<_>>(),
            ["Утром", "Днём", "Вечером"]
        );
        assert!(prepared.matches_form("Время?", &["Утром", "Днём", " ", " Вечером"]));
        assert!(!prepared.matches_form("Когда?", &["Утром", "Днём", "Вечером"]));
        assert!(!prepared.matches_form("Время?", &["Утром", "Вечером"]));
        assert!(!prepared.matches_form("Время?", &["Днём", "Утром", "Вечером"]));
        assert!(!prepared.matches_form("Время?", &["Утром", "Днём", "Вечером", "Ночью"]));
    }

    /// Проверяет границы количества и длины после исключения пустых строк.
    #[test]
    fn simple_poll_validates_only_saved_options() {
        let stream = Uuid::new_v4();
        let topic = Uuid::new_v4();
        let prepare = |question: &str, options: &[&str]| {
            PreparedPoll::simple(
                owner(),
                SessionGeneration(1),
                stream,
                topic,
                question,
                options,
            )
        };
        let longest_question = "Я".repeat(1000);
        let longest_option = "Я".repeat(200);
        let option_labels: Vec<_> = (0..PreparedPoll::MAX_OPTIONS)
            .map(|index| format!("Вариант {index}"))
            .collect();
        let mut options = vec![" ", longest_option.as_str()];
        options.extend(option_labels.iter().map(String::as_str));
        let prepared = prepare(&longest_question, &options[..=PreparedPoll::MAX_OPTIONS])
            .expect("допустимы 20 заполненных вариантов и пустая строка");
        assert_eq!(
            prepared.payload["questions"][0]["options"]
                .as_array()
                .expect("массив вариантов")
                .len(),
            PreparedPoll::MAX_OPTIONS
        );
        assert!(prepare("?", &options).is_none());
        assert!(prepare("?", &[" ", "Да"]).is_none());
        assert!(prepare("?", &["Да", "Нет", " да "]).is_none());
        assert!(prepare(" ", &["Да", "Нет"]).is_none());
        assert!(prepare(&"Я".repeat(1001), &["Да", "Нет"]).is_none());
        assert!(prepare("?", &["Да", "Нет", &"Я".repeat(201)]).is_none());
    }
}

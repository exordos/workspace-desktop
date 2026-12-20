//! Подбирает получателей из каталога мобильного профиля и ставит пересылку в очередь Core.

use uuid::Uuid;
use workspace_core::{
    messenger::{
        catalog::Chat,
        encryption::fragments::fragment_preview,
        forward::{ForwardOrigin, forward_preview, forward_spans},
        quote::{self, Block},
    },
    storage::HistoryScope,
};

use super::{
    MobileHistoryDelivery, MobileHistoryError, MobileHistoryStatus, MobileHistorySubscription,
};

/// Читаемая карточка пересылки для истории. Служебный URL остаётся в исходном теле.
#[derive(uniffi::Record, Clone, Eq, PartialEq)]
pub struct MobileForwardCard {
    pub author: Option<String>, // Подпись оригинала, если тело содержит одну корректную карточку.
    pub text: String,           // Открытый текст, защищённые ссылки заменены коротким превью.
}

impl MobileForwardCard {
    /// Проецирует одиночную карточку и скрывает внутренние адреса в других формах пересылки.
    pub(super) fn from_markdown(markdown: &str) -> Option<Self> {
        let spans = forward_spans(markdown);
        if spans.is_empty() {
            return None;
        }
        if let [span] = spans.as_slice()
            && let Some(reference) = span.reference.as_ref()
            && markdown[..span.range.start].trim().is_empty()
            && markdown[span.range.end..].trim().is_empty()
        {
            let text = if reference.plain {
                reference.snapshot.clone()
            } else {
                let public_text = forward_preview(&reference.snapshot);
                let public_text = fragment_preview(&public_text);
                quote::blocks(&public_text)
                    .into_iter()
                    .map(|block| match block {
                        Block::Text(text) => text.to_owned(),
                        Block::Quote(quote) => quote.author,
                    })
                    .collect::<Vec<_>>()
                    .join("\n\n")
            };
            return Some(Self {
                author: Some(reference.author.clone()),
                text,
            });
        }
        Some(Self {
            author: None,
            text: fragment_preview(&forward_preview(markdown)).into_owned(),
        })
    }
}

/// Уже существующий нативный разговор для выбора получателя.
#[derive(uniffi::Record)]
pub struct MobileForwardChat {
    pub id: String,                      // UUID лички или канала.
    pub title: String,                   // Подпись из каталога.
    pub direct: bool,                    // У лички тему выбирает Core.
    pub email: Option<String>,           // Помогает различить одноимённых собеседников.
    pub topics: Vec<MobileForwardTopic>, // Открытые темы канала, начиная с общей.
}

/// Точная тема получателя, видимая в каталоге.
#[derive(uniffi::Record)]
pub struct MobileForwardTopic {
    pub id: String,    // UUID темы в выбранном канале.
    pub title: String, // Название темы из каталога.
}

impl MobileForwardChat {
    /// Принимает только точную открытую тему выбранного канала или маршрут лички.
    fn selected_topic(&self, topic_id: Option<String>) -> Result<Option<Uuid>, MobileHistoryError> {
        match topic_id {
            None if self.direct => Ok(None),
            Some(id) if !self.direct && self.topics.iter().any(|topic| topic.id == id) => Ok(Some(
                id.parse().map_err(|_| MobileHistoryError::InvalidTopic)?,
            )),
            _ => Err(MobileHistoryError::ConversationUnavailable),
        }
    }

    /// Проецирует только нативные адреса, пригодные для выбора по правилам Desktop.
    fn from_chat(chat: &Chat) -> Option<Self> {
        if !chat.metadata.native_markdown {
            return None;
        }
        let mut topics: Vec<_> = chat
            .topics
            .iter()
            .filter(|topic| !topic.metadata.is_done)
            .collect();
        topics.sort_by_cached_key(|topic| {
            (
                !topic.metadata.is_default,
                topic.name.to_lowercase(),
                topic.id,
            )
        });
        if !chat.direct && topics.is_empty() {
            return None;
        }
        Some(Self {
            id: chat.id.to_string(),
            title: chat.name.clone(),
            direct: chat.direct,
            email: chat.metadata.direct_peer_email.clone(),
            topics: if chat.direct {
                Vec::new()
            } else {
                topics
                    .into_iter()
                    .map(|topic| MobileForwardTopic {
                        id: topic.id.to_string(),
                        title: topic.name.clone(),
                    })
                    .collect()
            },
        })
    }
}

impl MobileHistorySubscription {
    /// Проверяет, что исходный экран всё ещё может выполнять команды в своём входе.
    fn check_forward_access(&self) -> Result<(), MobileHistoryError> {
        if *self.close.borrow() {
            return Err(MobileHistoryError::Closed);
        }
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if self.snapshots.borrow().status != MobileHistoryStatus::Ready
            || !self.address.visible(&self.auth)
        {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        Ok(())
    }

    /// Читает действующий каталог из того же профиля, включая прямые чаты и открытые темы.
    fn forward_catalog(&self) -> Result<Vec<Chat>, MobileHistoryError> {
        self.check_forward_access()?;
        self.services
            .folders
            .snapshot(&self.auth, &self.address.owner, self.address.generation)
            .map(|snapshot| snapshot.chats)
            .map_err(|_| MobileHistoryError::ConversationUnavailable)
    }
}

#[uniffi::export]
impl MobileHistorySubscription {
    /// Возвращает получателей каталога одного входа для системного листа iOS.
    pub fn forward_chats(&self) -> Result<Vec<MobileForwardChat>, MobileHistoryError> {
        let mut chats: Vec<_> = self
            .forward_catalog()?
            .iter()
            .filter_map(MobileForwardChat::from_chat)
            .collect();
        chats.sort_by_cached_key(|chat| (chat.title.to_lowercase(), chat.id.clone()));
        self.check_forward_access()?;
        Ok(chats)
    }

    /// Ставит одно видимое подтверждённое сообщение в общую очередь пересылки.
    pub async fn forward_message(
        &self,
        message_id: String,
        chat_id: String,
        topic_id: Option<String>,
    ) -> Result<(), MobileHistoryError> {
        self.forward_messages(vec![message_id], chat_id, topic_id)
            .await
    }

    /// Проверяет все выбранные строки и ставит их в одну запись очереди.
    pub async fn forward_messages(
        &self,
        message_ids: Vec<String>,
        chat_id: String,
        topic_id: Option<String>,
    ) -> Result<(), MobileHistoryError> {
        self.forward_selection(message_ids, chat_id, topic_id, None)
            .await
    }

    /// Пересылает выделенный фрагмент одного подтверждённого сообщения.
    pub async fn forward_fragment(
        &self,
        message_id: String,
        fragment: String,
        chat_id: String,
        topic_id: Option<String>,
    ) -> Result<(), MobileHistoryError> {
        if fragment.trim().is_empty() {
            return Err(MobileHistoryError::MessageUnavailable);
        }
        self.forward_selection(vec![message_id], chat_id, topic_id, Some(fragment))
            .await
    }
}

impl MobileHistorySubscription {
    /// Проверяет общий маршрут пересылки и передаёт выделение ядру при его наличии.
    async fn forward_selection(
        &self,
        message_ids: Vec<String>,
        chat_id: String,
        topic_id: Option<String>,
        fragment: Option<String>,
    ) -> Result<(), MobileHistoryError> {
        let permit = self
            .forwarding
            .clone()
            .try_acquire_owned()
            .map_err(|_| MobileHistoryError::ActionBusy)?;
        let chats = self.forward_catalog()?;
        let selected = chats
            .iter()
            .find(|chat| chat.id.to_string() == chat_id)
            .and_then(MobileForwardChat::from_chat)
            .ok_or(MobileHistoryError::ConversationUnavailable)?;
        let topic_id = selected.selected_topic(topic_id)?;
        let target = HistoryScope {
            stream_id: chat_id
                .parse()
                .map_err(|_| MobileHistoryError::InvalidChat)?,
            topic_id,
        };
        if message_ids.is_empty() {
            return Err(MobileHistoryError::MessageUnavailable);
        }
        let address = self.address.clone();
        let original_chat = chats.iter().find(|chat| chat.id == address.scope.stream_id);
        let mut origins = Vec::new();
        let mut seen = std::collections::HashSet::new();
        {
            let snapshot = self.snapshots.borrow();
            for message_id in message_ids {
                let message_uuid: Uuid = message_id
                    .parse()
                    .map_err(|_| MobileHistoryError::MessageUnavailable)?;
                if !seen.insert(message_uuid) {
                    return Err(MobileHistoryError::MessageUnavailable);
                }
                let row = snapshot
                    .rows
                    .iter()
                    .find(|row| {
                        row.id == message_id && row.delivery == MobileHistoryDelivery::Confirmed
                    })
                    .ok_or(MobileHistoryError::MessageUnavailable)?;
                let topic = row
                    .forward_topic
                    .as_deref()
                    .and_then(|id| id.parse().ok())
                    .ok_or(MobileHistoryError::MessageUnavailable)?;
                let author_id = row
                    .forward_author
                    .as_deref()
                    .and_then(|id| id.parse::<Uuid>().ok());
                let author = author_id
                    .and_then(|id| {
                        chats
                            .iter()
                            .find(|chat| chat.direct && chat.metadata.direct_peer_id == Some(id))
                            .map(|chat| chat.name.clone())
                    })
                    .unwrap_or_default();
                origins.push((
                    ForwardOrigin {
                        scope: HistoryScope {
                            stream_id: address.scope.stream_id,
                            topic_id: Some(topic),
                        },
                        message_id: message_uuid,
                        author,
                        chat: original_chat
                            .map(|chat| chat.name.clone())
                            .unwrap_or_default(),
                    },
                    author_id,
                ));
            }
        }
        self.check_forward_access()?;
        let services = self.services.clone();
        let worker = services
            .read_executor
            .clone()
            .ok_or(MobileHistoryError::WorkerUnavailable)?;
        let result = worker
            .spawn(async move {
                // Допуск живёт вместе с задачей Rust, даже если Swift отменил ожидание результата.
                let _permit = permit;
                // После явного подтверждения команда принадлежит исходному входу, а не листу.
                let directory = services
                    .source
                    .sidebar_directory(&services.sync, &address.owner, address.generation)
                    .await
                    .unwrap_or_default();
                let origins: Vec<_> = origins
                    .into_iter()
                    .map(|(mut origin, author_id)| {
                        if origin.author.is_empty() {
                            if let Some((_, author)) =
                                directory.iter().find(|(id, _)| Some(*id) == author_id)
                            {
                                origin.author = author.display_name.clone();
                            }
                        }
                        origin
                    })
                    .collect();
                let result = if let Some(fragment) = fragment.as_deref() {
                    services
                        .source
                        .prepare_plain_message_fragment_forward(
                            &services.sync,
                            &address.owner,
                            address.generation,
                            &origins[0],
                            target,
                            fragment,
                        )
                        .await
                } else {
                    services
                        .source
                        .prepare_messages_forward(
                            &services.sync,
                            &address.owner,
                            address.generation,
                            &origins,
                            target,
                        )
                        .await
                };
                result.map(|_| ()).map_err(|_| {
                    log::debug!("mobile_history event=forward_preparation_failed");
                    MobileHistoryError::ActionFailed
                })
            })
            .await
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?;
        result?;
        // После записи смена экрана или входа не отменяет отправленную команду.
        if *self.close.borrow() {
            return Err(MobileHistoryError::ActionUnconfirmed);
        }
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::ActionUnconfirmed)
    }
}

#[cfg(test)]
mod tests {
    use workspace_core::messenger::forward::ForwardReference;

    use super::*;

    /// Каталог предлагает открытые темы только их канала и существующие нативные лички.
    #[test]
    fn forward_picker_projects_native_chats_and_open_channel_topics() {
        use workspace_core::messenger::catalog::{ChatMetadata, Topic, TopicMetadata};

        let topic = |id, is_default, is_done| Topic {
            id: Uuid::from_u128(id),
            name: format!("Тема {id}"),
            metadata: TopicMetadata {
                is_default,
                is_done,
                ..Default::default()
            },
        };
        let chat = |id, direct, native_markdown, topics| Chat {
            id: Uuid::from_u128(id),
            name: format!("Чат {id}"),
            direct,
            topics,
            metadata: ChatMetadata {
                native_markdown,
                ..Default::default()
            },
        };
        let channel = MobileForwardChat::from_chat(&chat(
            1,
            false,
            true,
            vec![
                topic(11, false, false),
                topic(12, true, false),
                topic(13, false, true),
            ],
        ))
        .unwrap();
        assert_eq!(channel.id, Uuid::from_u128(1).to_string());
        assert_eq!(
            channel
                .topics
                .iter()
                .map(|t| t.id.clone())
                .collect::<Vec<_>>(),
            vec![
                Uuid::from_u128(12).to_string(),
                Uuid::from_u128(11).to_string()
            ]
        );
        assert_eq!(
            channel
                .selected_topic(Some(Uuid::from_u128(11).to_string()))
                .unwrap(),
            Some(Uuid::from_u128(11))
        );
        assert!(
            channel
                .selected_topic(Some(Uuid::from_u128(31).to_string()))
                .is_err()
        );
        assert!(
            channel
                .selected_topic(Some(Uuid::from_u128(13).to_string()))
                .is_err()
        );
        assert!(channel.selected_topic(None).is_err());
        let direct = MobileForwardChat::from_chat(&chat(2, true, true, vec![])).unwrap();
        assert!(direct.direct && direct.topics.is_empty());
        assert_eq!(direct.selected_topic(None).unwrap(), None);
        assert!(
            direct
                .selected_topic(Some(Uuid::from_u128(11).to_string()))
                .is_err()
        );
        assert!(
            MobileForwardChat::from_chat(&chat(3, false, true, vec![topic(31, false, true)]))
                .is_none()
        );
        assert!(
            MobileForwardChat::from_chat(&chat(4, false, false, vec![topic(41, true, false)]))
                .is_none()
        );
    }

    /// В карточке остаются подпись и ответ, но не переданная в цитате выдержка или URN.
    #[test]
    fn displays_forwardable_snapshot_without_service_links() {
        let quote = quote::reference(Uuid::from_u128(2), "Вера", Some("Скрытая выдержка"));
        let source = ForwardReference {
            id: Uuid::from_u128(1),
            author: "Ира".to_owned(),
            snapshot: format!("{quote}\n\nПривет!"),
            plain: false,
            source: None,
        };
        let card = MobileForwardCard::from_markdown(&source.to_markdown()).unwrap();
        assert_eq!(card.author.as_deref(), Some("Ира"));
        assert_eq!(card.text, "Вера\n\nПривет!");
    }
}

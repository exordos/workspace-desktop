//! Передаёт мобильной оболочке общий каталог личных чатов. Здесь снимки и подписка.

use std::sync::Mutex;

use futures::{StreamExt, lock::Mutex as AsyncMutex};
use tokio::sync::watch;
use workspace_core::{
    auth::Auth,
    bootstrap::{ChatCatalog, ChatList, ChatListStatus, ChatLists},
    context::{OwnerContext as CoreOwnerContext, SessionGeneration},
    messenger::catalog::{Chat, PreviewPart, SidebarPreview, SidebarPreviewBody},
};

use crate::{
    login::OwnerContext,
    session::{SessionError, SessionStream},
};

/// Строка личного чата с данными, которые можно показать на мобильном экране.
#[derive(uniffi::Record, Debug, Clone, Eq, PartialEq)]
pub struct MobileChatRow {
    pub peer_id: Option<String>, // UUID собеседника для подписки на фото.
    pub chat_id: String,         // UUID чата.
    pub title: String,           // Название чата из каталога.
    pub preview: Option<String>, // Видимый текст обычного сообщения, если он доступен.
    pub last_message_at: Option<String>, // Момент UTC в RFC 3339, если время сообщения известно.
}

/// Состояние обновления каталога в текущем входе.
#[derive(uniffi::Enum, Debug, Clone, Copy, Eq, PartialEq)]
pub enum MobileChatListStatus {
    Loading, // Ожидается ответ сервера.
    Ready,   // Сервер подтвердил свежий снимок.
    Failed,  // Обновление не удалось, его можно запросить повторно.
}

/// Состояние каталога одного владельца и поколения.
#[derive(uniffi::Record, Debug, Clone, Eq, PartialEq)]
pub struct MobileChatList {
    pub owner: OwnerContext,              // Владелец и проект сессии.
    pub generation: u64,                  // Поколение, которому принадлежит снимок.
    pub status: MobileChatListStatus,     // Текущее состояние обновления.
    pub rows: Option<Vec<MobileChatRow>>, // None без видимого снимка. Пустой массив означает подтверждённый пустой список.
}

/// Данные одного читателя каталога, включая последнее переданное состояние.
struct Reader {
    lists: watch::Receiver<ChatLists>, // Последние списки из Bootstrap.
    sessions: SessionStream,           // Будит читателя при изменении или отзыве сеанса.
    previous: Option<MobileChatList>,  // Пропускаем повтор уже переданного снимка.
}

/// Подписка на личные чаты, привязанная к одному входу.
#[derive(uniffi::Object)]
pub struct MobileChatListSubscription {
    auth: Mutex<Option<Auth>>,     // Та же авторизация до закрытия подписки.
    owner: CoreOwnerContext,       // Аккаунт, организация и проект подписчика.
    generation: SessionGeneration, // Поколение исходного входа.
    reader: AsyncMutex<Reader>,    // Только один вызов next читает подписку.
    close: watch::Sender<bool>,    // Закрытие будит ожидающий next.
}

impl MobileChatListSubscription {
    /// Подписывается только на подтверждённое поколение переданного владельца.
    pub(crate) fn subscribe(
        auth: &Auth,
        catalog: &ChatCatalog,
        owner: CoreOwnerContext,
        generation: SessionGeneration,
    ) -> Result<Self, SessionError> {
        auth.with_confirmed_generation(&owner, generation, || ())?;
        Ok(Self {
            auth: Mutex::new(Some(auth.clone())),
            owner,
            generation,
            reader: AsyncMutex::new(Reader {
                lists: catalog.subscribe(),
                sessions: Box::pin(auth.subscribe()),
                previous: None,
            }),
            close: watch::channel(false).0,
        })
    }
}

#[uniffi::export]
impl MobileChatListSubscription {
    /// Ждёт новый снимок исходного входа. После закрытия или смены поколения возвращает None.
    pub async fn next(&self) -> Option<MobileChatList> {
        let mut closed = self.close.subscribe();
        let mut reader = self.reader.lock().await;
        while !*closed.borrow() {
            let snapshot = {
                let auth = self.auth.lock().unwrap();
                auth.as_ref()?
                    .with_confirmed_generation(&self.owner, self.generation, || {
                        let lists = reader.lists.borrow_and_update();
                        project(&self.owner, self.generation, lists.get(&self.owner))
                    })
                    .ok()?
            };
            if reader.previous.as_ref() != Some(&snapshot) {
                reader.previous = Some(snapshot.clone());
                return Some(snapshot);
            }
            let Reader {
                lists, sessions, ..
            } = &mut *reader;
            tokio::select! {
                biased;
                _ = closed.changed() => return None,
                session = sessions.next() => { session?; }
                changed = lists.changed() => { changed.ok()?; }
            }
        }
        None
    }

    /// Прерывает ожидающее чтение, повторное закрытие безопасно.
    pub fn close(&self) {
        self.auth.lock().unwrap().take();
        self.close.send_replace(true);
    }
}

/// Оставляет только личные чаты указанного поколения и сохраняет доступный кэш при сбое.
fn project(
    owner: &CoreOwnerContext,
    generation: SessionGeneration,
    list: Option<&ChatList>,
) -> MobileChatList {
    let list = list.filter(|list| list.generation == generation);
    let status = match list.map(|list| list.status) {
        Some(ChatListStatus::Ready) => MobileChatListStatus::Ready,
        Some(ChatListStatus::Failed) => MobileChatListStatus::Failed,
        Some(ChatListStatus::Loading) | None => MobileChatListStatus::Loading,
    };
    let rows = list.and_then(|list| {
        let rows: Vec<_> = list
            .chats
            .as_deref()?
            .iter()
            .filter(|chat| chat.direct)
            .map(chat_row)
            .collect();
        (status == MobileChatListStatus::Ready || !rows.is_empty()).then_some(rows)
    });
    MobileChatList {
        owner: owner.clone().into(),
        generation: generation.0,
        status,
        rows,
    }
}

/// Берёт только видимый текст общего превью, оставляя служебные поля в Rust.
fn chat_row(chat: &Chat) -> MobileChatRow {
    let preview = chat.metadata.preview.as_ref();
    MobileChatRow {
        peer_id: chat
            .metadata
            .direct_peer_id
            .filter(|id| !id.is_nil())
            .map(|id| id.to_string()),
        chat_id: chat.id.to_string(),
        title: chat.name.clone(),
        preview: preview.and_then(preview_text),
        last_message_at: preview.map(|preview| preview.created_at.as_str().to_owned()),
    }
}

/// Читает безопасный видимый текст общего превью.
pub(crate) fn preview_text(preview: &SidebarPreview) -> Option<String> {
    let SidebarPreviewBody::Summary(summary) = preview.body() else {
        return None;
    };
    let text: String = summary
        .parts()
        .iter()
        .map(|part| match part {
            PreviewPart::Text(text) => text.as_str(),
            _ => " ",
        })
        .collect();
    let text = text
        .split_whitespace()
        .filter(|word| !contains_address(word))
        .collect::<Vec<_>>()
        .join(" ");
    (!text.is_empty()).then_some(text)
}

/// Скрывает сырые ссылки, в том числе если адрес оказался подписью или частью обычного текста.
fn contains_address(word: &str) -> bool {
    let bare = word.trim_start_matches(['(', '[', '<', '"', '\'', '*', '`']);
    if bare
        .get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("www."))
        && bare.len() > 4
    {
        return true;
    }
    word.match_indices(':').any(|(index, _)| {
        let scheme = word[..index]
            .rsplit(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '+' | '-' | '.'))
            .next()
            .unwrap_or_default();
        let address = &word[index + 1..];
        // Слова с двоеточием тоже встречаются в обычных сообщениях.
        scheme.starts_with(|ch: char| ch.is_ascii_alphabetic())
            && !address.is_empty()
            && (address.starts_with('/')
                || matches!(
                    scheme.to_ascii_lowercase().as_str(),
                    "mailto"
                        | "tel"
                        | "sms"
                        | "urn"
                        | "data"
                        | "javascript"
                        | "vbscript"
                        | "blob"
                        | "magnet"
                        | "geo"
                        | "about"
                        | "http"
                        | "https"
                        | "ftp"
                ))
    })
}

#[cfg(test)]
mod tests;

//! Читает страницы известных файлов через допуск текущего окна истории.

use tokio::sync::oneshot;
use workspace_core::storage::media::MediaKind;

use super::{MobileHistoryError, MobileHistoryStatus, MobileHistorySubscription, Worker};

/// Данные файла для списка без сетевого адреса и локального пути.
#[derive(uniffi::Record, Clone, Eq, PartialEq)]
pub struct MobileFileGalleryItem {
    pub message_id: String,       // UUID исходного сообщения.
    pub file_id: String,          // UUID файла в исходном сообщении.
    pub topic_id: Option<String>, // Тема исходного сообщения, если известна.
    pub created_at: String,       // Серверное время сообщения в UTC.
    pub name: Option<String>,     // Имя файла, если оно известно.
    pub size_bytes: Option<u64>,  // Размер локальной копии в байтах, если известен.
    pub cached: bool,             // Оригинал уже сохранён локально.
}

/// Одна страница известных Core файлов.
#[derive(uniffi::Record, Clone, Eq, PartialEq)]
pub struct MobileFileGalleryPage {
    pub items: Vec<MobileFileGalleryItem>, // Файлы текущей страницы.
    pub has_more: bool,                    // Можно запросить следующую страницу.
}

/// Запрос страницы или проверенного источника открытия.
pub(super) enum GalleryRequest {
    List {
        reset: bool,
        reply: oneshot::Sender<Result<MobileFileGalleryPage, MobileHistoryError>>,
    }, // Страница списка.
    Open {
        message_id: uuid::Uuid,
        file_id: uuid::Uuid,
        reply: oneshot::Sender<
            Option<(
                super::MediaAccess,
                workspace_core::storage::media::MediaHistoryItem,
                u64,
            )>,
        >,
    }, // Точная запись ранее выданной страницы.
}

impl Worker {
    /// Обрабатывает запрос в последовательном рабочем потоке окна.
    pub(super) fn handle_gallery(&mut self, request: GalleryRequest) {
        match request {
            GalleryRequest::Open {
                message_id,
                file_id,
                reply,
            } => {
                let result = self
                    .media_access
                    .as_ref()
                    .filter(|_| self.address.visible(&self.auth))
                    .filter(|_| self.address.confirmed(&self.auth, || ()).is_some())
                    .and_then(|access| {
                        self.gallery_items.get(&(message_id, file_id)).map(|item| {
                            (access.clone(), item.clone(), *self.gallery_epoch.borrow())
                        })
                    });
                let _ = reply.send(result);
            }
            GalleryRequest::List { reset, reply } => {
                if reset {
                    self.gallery_items.clear();
                    self.gallery_started = false;
                    self.gallery_cursor = None;
                    self.gallery_epoch
                        .send_modify(|epoch| *epoch = epoch.wrapping_add(1));
                }
                let result = (|| {
                    if !self.address.visible(&self.auth)
                        || self.address.confirmed(&self.auth, || ()).is_none()
                    {
                        return Err(MobileHistoryError::ConversationUnavailable);
                    }
                    let access = self
                        .media_access
                        .as_ref()
                        .ok_or(MobileHistoryError::ConversationUnavailable)?;
                    if !reset && (!self.gallery_started || self.gallery_cursor.is_none()) {
                        return Err(MobileHistoryError::ActionFailed);
                    }
                    let page = self
                        .services
                        .source
                        .list_media(
                            &self.services.sync,
                            access,
                            false,
                            Some(MediaKind::File),
                            if reset {
                                None
                            } else {
                                self.gallery_cursor.clone()
                            },
                            50,
                        )
                        .map_err(|_| MobileHistoryError::ConversationUnavailable)?;
                    self.gallery_started = true;
                    self.gallery_cursor = page.next;
                    let items = page
                        .attachments
                        .into_iter()
                        .map(|item| {
                            let result = MobileFileGalleryItem {
                                message_id: item.message_id.to_string(),
                                file_id: item.file_id.to_string(),
                                topic_id: item.scope.topic_id.map(|id| id.to_string()),
                                created_at: item.created_at.clone(),
                                name: item.name.clone(),
                                size_bytes: item.size,
                                cached: item.cached,
                            };
                            self.gallery_items
                                .insert((item.message_id, item.file_id), item);
                            result
                        })
                        .collect();
                    Ok(MobileFileGalleryPage {
                        has_more: self.gallery_cursor.is_some(),
                        items,
                    })
                })();
                let _ = reply.send(result);
            }
        }
    }
}

#[uniffi::export]
impl MobileHistorySubscription {
    /// Запрашивает первую или следующую страницу файлов текущего окна.
    pub async fn list_files(
        &self,
        reset: bool,
    ) -> Result<MobileFileGalleryPage, MobileHistoryError> {
        if *self.close.borrow() {
            return Err(MobileHistoryError::Closed);
        }
        if self.address.confirmed(&self.auth, || ()).is_none() {
            return Err(MobileHistoryError::SessionUnavailable);
        }
        if !self.address.visible(&self.auth)
            || self.snapshots.borrow().status != MobileHistoryStatus::Ready
        {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let (reply, result) = oneshot::channel();
        self.gallery
            .try_send(GalleryRequest::List { reset, reply })
            .map_err(|error| match error {
                tokio::sync::mpsc::error::TrySendError::Full(_) => MobileHistoryError::ActionBusy,
                tokio::sync::mpsc::error::TrySendError::Closed(_) => {
                    MobileHistoryError::ConversationUnavailable
                }
            })?;
        let page = result
            .await
            .map_err(|_| MobileHistoryError::ConversationUnavailable)??;
        if *self.close.borrow() {
            return Err(MobileHistoryError::Closed);
        }
        if self.address.confirmed(&self.auth, || ()).is_none() {
            return Err(MobileHistoryError::SessionUnavailable);
        }
        if !self.address.visible(&self.auth)
            || self.snapshots.borrow().status != MobileHistoryStatus::Ready
        {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        Ok(page)
    }
}

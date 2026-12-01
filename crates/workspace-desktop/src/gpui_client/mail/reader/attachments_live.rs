//! Показывает метаданные вложений и состояние сохранения в рабочем читателе.

use crate::gpui_client::mail::attachment::attachment_size;
use workspace_core::mail::{MAX_MAIL_DOWNLOAD_BYTES, MailAttachment};

use super::*;

/// Состояние просмотра или сохранения одного файла.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(in crate::gpui_client::mail) enum ReaderAttachmentStatus {
    Checking,    // Метаданные запрошены.
    Unavailable, // Метаданные не получены, запрос можно повторить.
    Ready,       // Файл готов к сохранению.
    Saving,      // Идёт выбор пути либо сохранение.
    Saved,       // Оригинал записан в выбранное место.
    Failed,      // Оригинал не удалось сохранить.
    Occupied,    // В выбранном месте уже есть файл.
    TooLarge,    // Оригинал больше локального предела чтения.
}

/// Одна строка вложения с постоянным фокусом кнопки.
pub(super) struct ReaderAttachment {
    urn: String,                      // Ссылка из открытого письма.
    metadata: Option<MailAttachment>, // Метаданные, полученные под активным входом.
    status: ReaderAttachmentStatus,   // Текущий результат чтения или сохранения.
    focus: FocusHandle,               // Фокус карточки при работе с клавиатурой.
}

impl MailReader {
    /// Создаёт строки для ссылок нового письма, пока сервер подтверждает метаданные.
    pub(in crate::gpui_client::mail) fn reset_live_attachments(
        &mut self,
        urns: &[String],
        cx: &mut Context<Self>,
    ) {
        self.live_files = urns
            .iter()
            .map(|urn| ReaderAttachment {
                urn: urn.clone(),
                metadata: None,
                status: ReaderAttachmentStatus::Checking,
                focus: cx.focus_handle().tab_stop(true),
            })
            .collect();
        cx.notify();
    }

    /// Обновляет имя, размер и доступность конкретного вложения.
    pub(in crate::gpui_client::mail) fn apply_live_attachment(
        &mut self,
        urn: &str,
        file: Option<MailAttachment>,
        cx: &mut Context<Self>,
    ) {
        if let Some(row) = self.live_files.iter_mut().find(|row| row.urn == urn) {
            row.status = match &file {
                Some(file) if file.size_bytes > MAX_MAIL_DOWNLOAD_BYTES as u64 => {
                    ReaderAttachmentStatus::TooLarge
                }
                Some(_) => ReaderAttachmentStatus::Ready,
                None => ReaderAttachmentStatus::Unavailable,
            };
            row.metadata = file;
            cx.notify();
        }
    }

    /// Возвращает подтверждённую запись, когда её можно запросить для сохранения.
    pub(in crate::gpui_client::mail) fn downloadable_attachment(
        &self,
        urn: &str,
    ) -> Option<MailAttachment> {
        self.live_files
            .iter()
            .find(|row| {
                row.urn == urn
                    && matches!(
                        row.status,
                        ReaderAttachmentStatus::Ready
                            | ReaderAttachmentStatus::Saved
                            | ReaderAttachmentStatus::Failed
                            | ReaderAttachmentStatus::Occupied
                    )
            })?
            .metadata
            .clone()
    }

    /// Показывает состояние запроса или сохранения, сохраняя метаданные файла.
    pub(in crate::gpui_client::mail) fn set_attachment_status(
        &mut self,
        urn: &str,
        status: ReaderAttachmentStatus,
        cx: &mut Context<Self>,
    ) {
        if let Some(row) = self.live_files.iter_mut().find(|row| row.urn == urn) {
            row.status = status;
            cx.notify();
        }
    }

    /// Рисует карточки только по ссылкам текущего рабочего письма.
    pub(super) fn live_attachment_cards(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.live_files.is_empty() {
            return None;
        }
        let mut cards = div().flex().flex_wrap().gap(px(8.));
        let language = self.language;
        for (index, row) in self.live_files.iter().enumerate() {
            let name = row
                .metadata
                .as_ref()
                .filter(|file| !file.name.trim().is_empty())
                .map_or_else(
                    || language.tr("mail.attachments.unnamed").into(),
                    |file| file.name.clone(),
                );
            let size = row
                .metadata
                .as_ref()
                .map(|file| attachment_size(file.size_bytes, language));
            let state = match row.status {
                ReaderAttachmentStatus::Checking => Some("mail.attachments.checking"),
                ReaderAttachmentStatus::Unavailable => Some("mail.attachments.unavailable"),
                ReaderAttachmentStatus::Ready => None,
                ReaderAttachmentStatus::Saving => Some("mail.reader.downloading"),
                ReaderAttachmentStatus::Saved => Some("mail.attachments.saved"),
                ReaderAttachmentStatus::Failed => Some("mail.reader.download_error"),
                ReaderAttachmentStatus::Occupied => Some("mail.attachments.occupied"),
                ReaderAttachmentStatus::TooLarge => Some("mail.attachments.download_too_large"),
            };
            let detail = match (size, state) {
                (Some(size), Some(key)) => format!("{size} · {}", language.tr(key)),
                (Some(size), None) => size,
                (None, Some(key)) => language.tr(key).into(),
                (None, None) => String::new(),
            };
            let disabled = matches!(
                row.status,
                ReaderAttachmentStatus::Checking
                    | ReaderAttachmentStatus::Saving
                    | ReaderAttachmentStatus::TooLarge
            );
            let resolve = row.status == ReaderAttachmentStatus::Unavailable;
            let reader = cx.entity().downgrade();
            let urn = row.urn.clone();
            cards = cards.child(
                attachment_card_focused(
                    ("mail-reader-live-attachment", index),
                    name,
                    detail,
                    language.tr(if resolve {
                        "mail.reader.retry"
                    } else {
                        "mail.reader.download"
                    }),
                    (disabled, Some(&row.focus)),
                    palette,
                    move |_, app| {
                        let event = if resolve {
                            ReaderEvent::ResolveAttachment(urn.clone())
                        } else {
                            ReaderEvent::DownloadAttachment(urn.clone())
                        };
                        let _ = reader.update(app, |_, cx| cx.emit(event));
                    },
                )
                .debug_selector(move || {
                    if disabled {
                        "mail-reader-live-attachment-wait"
                    } else {
                        "mail-reader-live-attachment"
                    }
                    .into()
                }),
            );
        }
        Some(cards)
    }
}

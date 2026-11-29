//! Показывает настоящие вложения черновика с результатами выбора и загрузки.

use std::collections::HashMap;

use crate::gpui_client::mail::attachment::{attachment_card, attachment_size};
use gpui::SharedString;
use workspace_core::mail::MailAttachment;

use super::*;

/// Ошибка отдельного выбранного файла, объясняющая причину рядом с редактором.
#[derive(Clone, Copy)]
pub(in crate::gpui_client::mail) enum AttachmentProblem {
    Picker,   // Системный выбор файла не завершился.
    Read,     // Выбранный файл нельзя прочитать.
    TooLarge, // Файл больше допустимого объёма запроса Workspace.
    Upload,   // API не подтвердил загрузку.
    Unknown,  // API мог принять файл, но пригодной ссылки пока нет.
}

impl AttachmentProblem {
    /// Возвращает ключ перевода для причины ошибки выбора или загрузки.
    fn key(self) -> &'static str {
        match self {
            Self::Picker => "mail.attachments.picker_error",
            Self::Read => "mail.attachments.read_error",
            Self::TooLarge => "mail.attachments.upload_too_large",
            Self::Upload => "mail.attachments.upload_error",
            Self::Unknown => "mail.attachments.upload_unknown",
        }
    }
}

/// Метаданные и видимые результаты вложений одного экземпляра редактора.
#[derive(Default)]
pub(super) struct ComposeAttachmentCards {
    files: HashMap<String, MailAttachment>, // Метаданные, полученные для точной ссылки черновика.
    checking: bool,                         // Идёт чтение метаданных ранее сохранённых файлов.
    uploading: bool,                        // Открыт выбор файла или идёт передача.
    errors: Vec<(String, AttachmentProblem)>, // Ошибки файлов последнего выбора.
}

impl MailCompose {
    /// Указывает, может ли отправка уже учесть все выбранные файлы.
    pub(in crate::gpui_client::mail) fn attachment_upload_busy(&self) -> bool {
        self.attachment_cards.uploading
    }

    /// Показывает начало выбора и сбрасывает результаты предыдущего выбора.
    pub(in crate::gpui_client::mail) fn begin_attachment_upload(&mut self, cx: &mut Context<Self>) {
        self.attachment_cards.uploading = true;
        self.attachment_cards.errors.clear();
        cx.notify();
    }

    /// Снимает состояние выбора и передачи, не меняя состав черновика.
    pub(in crate::gpui_client::mail) fn finish_attachment_upload(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        self.attachment_cards.uploading = false;
        cx.notify();
    }

    /// Обновляет карточку подтверждённого файла и добавляет его ссылку в черновик.
    pub(in crate::gpui_client::mail) fn attach_uploaded(
        &mut self,
        file: MailAttachment,
        cx: &mut Context<Self>,
    ) {
        let urn = file.urn.clone();
        self.attachment_cards.files.insert(urn.clone(), file);
        let mut urns = self.attachment_urns().to_vec();
        if !urns.contains(&urn) {
            urns.push(urn);
            self.set_attachment_urns(urns, cx);
        }
        cx.notify();
    }

    /// Показывает причину, по которой отдельный файл не добавился.
    pub(in crate::gpui_client::mail) fn attachment_problem(
        &mut self,
        name: String,
        problem: AttachmentProblem,
        cx: &mut Context<Self>,
    ) {
        self.attachment_cards.errors.push((name, problem));
        cx.notify();
    }

    /// Показывает, что метаданные прежних вложений ещё проверяются.
    pub(in crate::gpui_client::mail) fn checking_attachment_cards(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        self.attachment_cards.checking = true;
        cx.notify();
    }

    /// Принимает подтверждённые метаданные, сохраняя исходный список ссылок.
    pub(in crate::gpui_client::mail) fn apply_attachment_cards(
        &mut self,
        files: Vec<MailAttachment>,
        cx: &mut Context<Self>,
    ) {
        self.attachment_cards.checking = false;
        self.attachment_cards
            .files
            .extend(files.into_iter().map(|file| (file.urn.clone(), file)));
        cx.notify();
    }

    /// Рисует только серверные или уже загруженные файлы текущего черновика.
    pub(super) fn live_attachments(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut cards = div().flex().flex_col().gap(px(6.));
        let mut rows = div().flex().flex_wrap().gap(px(8.));
        let language = self.language;
        for urn in self.attachment_urns() {
            let file = self.attachment_cards.files.get(urn);
            let name = file.map_or_else(
                || language.tr("mail.attachments.unnamed").into(),
                |file| file.name.clone(),
            );
            let detail = file.map_or_else(
                || {
                    language
                        .tr(if self.attachment_cards.checking {
                            "mail.attachments.checking"
                        } else {
                            "mail.attachments.unavailable"
                        })
                        .into()
                },
                |file| attachment_size(file.size_bytes, language),
            );
            let editor = cx.entity().downgrade();
            let id = urn.clone();
            let selector = format!("mail-compose-live-attachment-{urn}");
            rows = rows.child(
                attachment_card(
                    SharedString::from(selector.clone()),
                    name,
                    detail,
                    language.tr("mail.compose.remove"),
                    false,
                    palette,
                    move |_, app| {
                        let _ = editor.update(app, |_, cx| {
                            cx.emit(ComposeEvent::RemoveAttachment(id.clone()))
                        });
                    },
                )
                .debug_selector(move || selector.clone()),
            );
        }
        if !self.attachment_urns().is_empty() {
            cards = cards.child(rows);
        }
        if self.attachment_cards.uploading {
            cards = cards.child(label(
                palette,
                TextRole::Label,
                language.tr("mail.attachments.uploading"),
            ));
        }
        for (name, error) in &self.attachment_cards.errors {
            let message = language.tr(error.key());
            let detail = if name.is_empty() {
                message.to_owned()
            } else {
                format!("{name} · {message}")
            };
            cards = cards.child(label(palette, TextRole::Label, detail));
        }
        cards
    }
}

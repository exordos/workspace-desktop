//! Хранит состояния загрузки и показывает вложения рабочей почты и галереи общими карточками.

use std::{collections::HashMap, path::Path};

use crate::gpui_client::mail::attachment::{attachment_card, attachment_size};
use gpui::{Div, SharedString, Stateful};
use workspace_core::mail::MailAttachment;

use super::*;

const DEMO_FILE_BYTES: u64 = 1_468_006;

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

    /// Собирает карточки текущего черновика и состояния выбора или передачи.
    pub(super) fn compose_attachments(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let has_files = !self.attachment_urns().is_empty() || !self.attachments.is_empty();
        if !has_files && !self.attachment_cards.uploading && self.attachment_cards.errors.is_empty()
        {
            return None;
        }

        let language = self.language;
        let editor = cx.weak_entity();
        let mut cards = div().flex().flex_col().flex_none().gap(px(6.));
        if has_files {
            cards = cards.child(
                div()
                    .id("mail-compose-files")
                    .debug_selector(|| "mail-compose-files".into())
                    .flex()
                    .flex_wrap()
                    .gap(px(8.))
                    .children(
                        self.attachment_urns()
                            .iter()
                            .map(|urn| self.live_attachment_card(urn, palette, cx)),
                    )
                    .children(
                        self.attachments
                            .iter()
                            .map(|attachment| self.demo_attachment_card(attachment, palette, cx)),
                    ),
            );
        }
        for attachment in self
            .attachments
            .iter()
            .filter(|attachment| attachment.failed)
        {
            let id = attachment.id;
            let editor = editor.clone();
            cards = cards.child(
                Button::new(
                    ("mail-compose-remove-file", id),
                    language.tr("mail.compose.remove"),
                )
                .render(palette, None, move |_, app| {
                    let _ = editor.update(app, |view, cx| {
                        view.attachments.retain(|attachment| attachment.id != id);
                        cx.notify();
                    });
                }),
            );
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
        Some(cards)
    }

    /// Показывает сведения о подтверждённом файле и передаёт команду удаления по URN.
    fn live_attachment_card(
        &self,
        urn: &str,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let language = self.language;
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
            |file| file_details(&file.name, file.size_bytes, language),
        );
        let editor = cx.weak_entity();
        let id = urn.to_owned();
        let selector = format!("mail-compose-live-attachment-{urn}");
        attachment_card(
            SharedString::from(selector.clone()),
            name,
            detail,
            language.tr("mail.compose.remove"),
            !self.fields_editable(),
            palette,
            move |_, app| {
                let _ = editor.update(app, |_, cx| {
                    cx.emit(ComposeEvent::RemoveAttachment(id.clone()));
                });
            },
        )
        .max_w_full()
        .debug_selector(move || selector.clone())
    }

    /// Рисует галерейный файл той же карточкой, включая пример повтора после ошибки.
    fn demo_attachment_card(
        &self,
        attachment: &Attachment,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let editor = cx.weak_entity();
        let id = attachment.id;
        let failed = attachment.failed;
        attachment_card(
            ("mail-compose-file", id),
            attachment.name.clone(),
            if failed {
                self.language.tr("mail.compose.fileFailed").into()
            } else {
                file_details(&attachment.name, DEMO_FILE_BYTES, self.language)
            },
            self.language.tr(if failed {
                "mail.compose.retry"
            } else {
                "mail.compose.remove"
            }),
            false,
            palette,
            move |_, app| {
                let _ = editor.update(app, |view, cx| {
                    if failed {
                        if let Some(attachment) = view
                            .attachments
                            .iter_mut()
                            .find(|attachment| attachment.id == id)
                        {
                            attachment.failed = false;
                        }
                    } else {
                        view.attachments.retain(|attachment| attachment.id != id);
                    }
                    cx.notify();
                });
            },
        )
        .max_w_full()
    }
}

/// Ставит краткое расширение файла рядом с размером, как в макете карточки.
fn file_details(name: &str, bytes: u64, language: Language) -> String {
    let size = attachment_size(bytes, language);
    let extension = Path::new(name)
        .extension()
        .and_then(|extension| extension.to_str())
        .filter(|extension| {
            !extension.is_empty()
                && extension.len() <= 5
                && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
        });
    match extension {
        Some(extension) => format!("{} · {size}", extension.to_ascii_uppercase()),
        None => size,
    }
}

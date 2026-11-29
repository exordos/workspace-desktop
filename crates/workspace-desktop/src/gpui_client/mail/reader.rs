//! Локальный экран чтения почты: навигация, действия, вложения и приглашение.

mod attachments_live;
mod write;

pub(super) use attachments_live::ReaderAttachmentStatus;
pub(super) use write::ReaderActions;

use super::{attachment::attachment_card_focused, inbox::MailDestination};
use crate::gpui_client::{
    preferences::Language,
    ui::{
        Avatar, AvatarSize, Button, ButtonAppearance, Icon, Palette, TextRole, label,
        popup::tooltip,
    },
};
use gpui::{
    Context, Div, EventEmitter, FocusHandle, FontWeight, Render, ScrollHandle, Window, div,
    prelude::*, px,
};

/// Данные письма, передаваемые списком в экран чтения.
#[derive(Clone, Debug)]
pub(super) struct ReaderMessage {
    pub id: String,      // Стабильный идентификатор письма.
    pub author: String,  // Имя отправителя.
    pub address: String, // Адрес отправителя для ответа.
    pub subject: String, // Тема письма.
    pub time: String,    // Подготовленная для показа дата и время.
    pub body: String,    // Обычный текст письма.
    pub read: bool,      // Отметка прочтения.
    pub starred: bool,   // Отметка избранного.
}

/// Вариант создаваемого ответа.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ComposeKind {
    Reply,    // Ответ автору.
    ReplyAll, // Ответ всем получателям.
    Forward,  // Пересылка.
}

/// Исходные данные для предварительного заполнения редактора.
#[derive(Clone, Debug)]
pub(super) struct ComposeRequest {
    pub kind: ComposeKind,      // Выбранный вариант.
    pub message: ReaderMessage, // Исходное письмо и его стабильный ID.
}

/// Навигация и изменение отметок для связывающего экрана.
pub(super) enum ReaderEvent {
    Back,                                        // Вернуться к списку.
    Change(workspace_core::mail::MessageAction), // Установить флаг или переместить настоящее письмо.
    RetryChange, // Повторить предыдущее намерение после проверки его результата.
    PermanentDelete(uuid::Uuid), // Запросить подтверждение удаления показанного письма.
    DownloadAttachment(String), // Выбрать путь и скачать файл по его ссылке.
    ResolveAttachment(String), // Повторить чтение метаданных файла.
    Move {
        id: String,                   // Стабильный ID переносимого письма.
        destination: MailDestination, // Папка назначения.
    }, // Переместить письмо в локальную папку.
    Compose(ComposeRequest), // Открыть редактор с исходным письмом.
    StateChanged {
        id: String,    // Стабильный ID письма.
        read: bool,    // Новая отметка прочтения.
        starred: bool, // Новая отметка избранного.
    }, // Обновить строку списка.
}

/// Демонстрационное состояние доступности письма.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReaderLoad {
    Ready,       // Письмо доступно.
    Loading,     // Идёт загрузка.
    Unavailable, // Загрузка завершилась ошибкой.
}

/// Локальные состояния действия над вложением.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FileState {
    Ready,       // Файл можно скачать.
    Downloading, // Идёт демонстрационное скачивание.
    Failed,      // Первая попытка завершилась ошибкой.
    Downloaded,  // Повтор завершён.
}

/// Локальный результат ответа на приглашение.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InvitationState {
    Pending,  // Доступен первый ответ.
    Sending,  // Идёт демонстрационный ответ.
    Accepted, // Участие подтверждено.
    Declined, // Приглашение отклонено.
    Failed,   // Отправку ответа можно повторить.
}

/// Независимый экран письма, который не обращается к сети.
pub(super) struct MailReader {
    language: Language,                                  // Язык выбранного аккаунта.
    preview: bool,                  // Галерея показывает демонстрационные действия.
    actions: ReaderActions,         // Серверные команды, доступные для рабочего письма.
    move_open: bool,                // Раскрыт выбор папки для переноса.
    message: Option<ReaderMessage>, // Открытое письмо.
    load: ReaderLoad,               // Состояние демонстрационной загрузки.
    scroll: ScrollHandle,           // Положение длинного письма.
    file: FileState,                // Результат демонстрационного скачивания.
    live_files: Vec<attachments_live::ReaderAttachment>, // Вложения открытого рабочего письма.
    invitation: InvitationState,    // Результат демонстрационного ответа.
    thread_open: bool,              // Раскрыто предыдущее письмо цепочки.
    focus: Vec<FocusHandle>,        // Постоянный фокус действий просмотра.
    revision: u64,                  // Отличает повторное открытие того же письма.
}
impl EventEmitter<ReaderEvent> for MailReader {}

impl MailReader {
    /// Создаёт экран для явного языка аккаунта.
    pub(super) fn new(language: Language, cx: &mut Context<Self>) -> Self {
        Self {
            language,
            preview: true,
            actions: ReaderActions::default(),
            move_open: false,
            message: None,
            load: ReaderLoad::Ready,
            scroll: ScrollHandle::new(),
            file: FileState::Ready,
            live_files: Vec::new(),
            invitation: InvitationState::Pending,
            thread_open: false,
            revision: 0,
            focus: (0..22).map(|_| cx.focus_handle().tab_stop(true)).collect(),
        }
    }

    /// Создаёт экран, который показывает письмо и передаёт команды рабочей странице.
    pub(super) fn live(language: Language, back: FocusHandle, cx: &mut Context<Self>) -> Self {
        let mut reader = Self::new(language, cx);
        reader.preview = false;
        reader.focus[0] = back;
        reader
    }

    /// Показывает серверное письмо с его исходными отметками.
    pub(super) fn show_loaded(&mut self, message: ReaderMessage, cx: &mut Context<Self>) {
        self.message = Some(message);
        self.move_open = false;
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        cx.notify();
    }

    /// Сбрасывает письмо, когда пользователь возвращается к списку.
    pub(super) fn clear(&mut self, cx: &mut Context<Self>) {
        self.message = None;
        self.move_open = false;
        cx.notify();
    }

    /// Обновляет подписи чтения для того же письма.
    pub(super) fn set_language(
        &mut self,
        language: Language,
        time: String,
        cx: &mut Context<Self>,
    ) {
        self.language = language;
        if let Some(message) = &mut self.message {
            message.time = time;
        }
        cx.notify();
    }

    /// Открывает переданное письмо и сбрасывает состояния предыдущего просмотра.
    pub(super) fn open(&mut self, message: ReaderMessage, cx: &mut Context<Self>) {
        self.revision = self.revision.wrapping_add(1);
        let revision = self.revision;
        self.load = match message.id.as_str() {
            "demo-5" => ReaderLoad::Unavailable,
            "demo-3" => ReaderLoad::Loading,
            _ => ReaderLoad::Ready,
        };
        self.message = Some(message);
        if self.load == ReaderLoad::Loading {
            cx.spawn(async move |reader, cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(500))
                    .await;
                let _ = reader.update(cx, |reader, cx| {
                    if reader.revision == revision
                        && reader.load == ReaderLoad::Loading
                        && reader
                            .message
                            .as_ref()
                            .is_some_and(|message| message.id == "demo-3")
                    {
                        reader.load = ReaderLoad::Ready;
                        reader.mark_read(cx);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.file = FileState::Ready;
        self.invitation = InvitationState::Pending;
        self.thread_open = false;
        self.scroll.set_offset(gpui::point(px(0.), px(0.)));
        if self.load == ReaderLoad::Ready {
            self.mark_read(cx);
        }
        cx.notify();
    }
    /// Отмечает письмо только после успешного открытия.
    fn mark_read(&mut self, cx: &mut Context<Self>) {
        if let Some(message) = &mut self.message {
            message.read = true;
        }
        self.emit_state(cx);
    }
    /// Сообщает списку текущие отметки письма.
    fn emit_state(&self, cx: &mut Context<Self>) {
        if let Some(message) = &self.message {
            cx.emit(ReaderEvent::StateChanged {
                id: message.id.clone(),
                read: message.read,
                starred: message.starred,
            });
        }
    }
    /// Передаёт редактору намерение и данные исходного письма.
    fn compose(&self, kind: ComposeKind, cx: &mut Context<Self>) {
        if let Some(message) = &self.message {
            cx.emit(ReaderEvent::Compose(ComposeRequest {
                kind,
                message: message.clone(),
            }));
        }
    }

    /// Показывает отправителя и время одинаково для каждого письма цепочки.
    fn author(&self, palette: Palette, message: &ReaderMessage) -> Div {
        let author = if message.author.is_empty() {
            self.language.tr("mail.page.noSender")
        } else {
            &message.author
        };
        let mut avatar = Avatar::from_initials(author.chars().next().unwrap_or('?').to_string());
        avatar.size = AvatarSize::Small;
        div()
            .flex()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(avatar.render(palette))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                label(palette, TextRole::Label, author.to_owned())
                                    .line_height(px(17.))
                                    .font_weight(FontWeight::SEMIBOLD),
                            )
                            .when(
                                !message.address.is_empty() && message.address != message.author,
                                |column| {
                                    column.child(
                                        label(palette, TextRole::Body, message.address.clone())
                                            .line_height(px(16.))
                                            .text_color(palette.text_secondary),
                                    )
                                },
                            ),
                    ),
            )
            .child(
                label(palette, TextRole::Label, message.time.clone())
                    .text_color(palette.text_secondary),
            )
    }

    /// Разделяет абзацы письма, сохраняя одиночные переносы внутри них.
    fn body(palette: Palette, text: &str) -> Div {
        div().flex().flex_col().gap(px(12.)).children(
            text.split("\n\n")
                .map(|paragraph| label(palette, TextRole::Body, paragraph.to_owned())),
        )
    }

    /// Размещает тему и отправителя в прокручиваемом содержимом обоих режимов.
    fn message_content(&self, palette: Palette, message: &ReaderMessage) -> gpui::Stateful<Div> {
        let subject = if message.subject.is_empty() {
            self.language.tr("mail.page.noSubject")
        } else {
            &message.subject
        };
        div()
            .id("reader-scroll")
            .debug_selector(|| "mail-reader-content".into())
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                label(palette, TextRole::ProfileHeading, subject.to_owned())
                    .text_size(px(22.))
                    .line_height(px(33.))
                    .font_weight(FontWeight::SEMIBOLD),
            )
            .child(self.author(palette, message))
    }

    /// Собирает действия ответа с отдельным фокусом для каждой записи.
    fn reply_actions(
        &self,
        palette: Palette,
        ids: [&'static str; 3],
        focus_start: usize,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut actions = div().flex().flex_wrap().justify_end().gap(px(8.));
        for (index, (id, key, kind)) in [
            (ids[0], "mail.reader.reply", ComposeKind::Reply),
            (ids[1], "mail.reader.reply_all", ComposeKind::ReplyAll),
            (ids[2], "mail.reader.forward", ComposeKind::Forward),
        ]
        .into_iter()
        .enumerate()
        {
            let entity = cx.entity().downgrade();
            let mut button = Button::new(id, self.language.tr(key));
            button.icon = Some(match kind {
                ComposeKind::Forward => Icon::Forward,
                ComposeKind::Reply | ComposeKind::ReplyAll => Icon::Reply,
            });
            actions = actions.child(
                button
                    .render_with_icon_size(
                        palette,
                        Some(&self.focus[focus_start + index]),
                        px(28.),
                        move |_, app| {
                            let _ = entity.update(app, |reader, cx| reader.compose(kind, cx));
                        },
                    )
                    .h(px(40.))
                    .px(px(16.))
                    .border_1()
                    .border_color(palette.border)
                    .debug_selector(move || id.into()),
            );
        }
        actions
    }
}

impl Render for MailReader {
    /// Рисует панель и прокручиваемое письмо в палитре текущего окна.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        let language = self.language;
        let entity = cx.entity().downgrade();
        let back = Button::new("reader-back", language.tr("mail.reader.back")).render(
            palette,
            Some(&self.focus[0]),
            {
                let entity = entity.clone();
                move |_, app| {
                    let _ = entity.update(app, |_, cx| cx.emit(ReaderEvent::Back));
                }
            },
        );
        let mut root = div()
            .id("mail-reader")
            .debug_selector(|| "mail-reader".into())
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(20.))
            .text_color(palette.text);
        if self.load != ReaderLoad::Ready {
            root = root.child(
                div()
                    .flex()
                    .child(back.debug_selector(|| "reader-back".into())),
            );
            let key = if self.load == ReaderLoad::Loading {
                "mail.reader.loading"
            } else {
                "mail.reader.unavailable"
            };
            root = root.child(label(palette, TextRole::Label, language.tr(key)));
            if self.load == ReaderLoad::Unavailable {
                root = root.child(
                    Button::new("reader-retry", language.tr("mail.reader.retry"))
                        .render(palette, Some(&self.focus[6]), move |_, app| {
                            let _ = entity.update(app, |reader, cx| {
                                reader.load = ReaderLoad::Ready;
                                reader.mark_read(cx);
                                cx.notify();
                            });
                        })
                        .debug_selector(|| "reader-retry".into()),
                );
            }
            return root;
        }
        let Some(message) = self.message.clone() else {
            return root;
        };
        if !self.preview {
            return root
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(back.debug_selector(|| "reader-back".into()))
                        .child(self.live_toolbar(palette, &message, cx)),
                )
                .children(self.live_move_menu(palette, cx))
                .children(self.live_status(palette, cx))
                .child(
                    self.message_content(palette, &message)
                        .child(Self::body(palette, &message.body))
                        .children(self.live_attachment_cards(palette, cx)),
                );
        }
        let mut left_toolbar = div().flex().gap(px(8.));
        let mut right_toolbar = div().flex().gap(px(8.));
        for (index, (id, key, action)) in [
            ("reader-archive", "mail.reader.archive", 3),
            (
                "reader-read",
                if message.read {
                    "mail.reader.unread"
                } else {
                    "mail.reader.read"
                },
                1,
            ),
            ("reader-spam", "mail.reader.spam", 4),
            ("reader-delete", "mail.reader.delete", 5),
            (
                "reader-star",
                if message.starred {
                    "mail.reader.unstar"
                } else {
                    "mail.reader.star"
                },
                2,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let entity = entity.clone();
            let mut button = Button::new(id, "");
            button.icon = (action != 5).then_some(match action {
                1 => Icon::Envelope,
                2 => {
                    if message.starred {
                        Icon::Star
                    } else {
                        Icon::MailStar
                    }
                }
                3 => Icon::MailInventory,
                4 => Icon::MailReport,
                _ => Icon::MailDelete,
            });
            let control = button
                .render_with_icon_size(
                    palette,
                    Some(&self.focus[index + 1]),
                    px(28.),
                    move |_, app| {
                        let _ = entity.update(app, |reader, cx| {
                            if let Some(message) = &mut reader.message {
                                if action == 1 {
                                    message.read = !message.read;
                                }
                                if action == 2 {
                                    message.starred = !message.starred;
                                }
                            }
                            if action >= 3 {
                                if let Some(message) = &reader.message {
                                    let destination = match action {
                                        3 => MailDestination::Archive,
                                        4 => MailDestination::Spam,
                                        _ => MailDestination::Trash,
                                    };
                                    cx.emit(ReaderEvent::Move {
                                        id: message.id.clone(),
                                        destination,
                                    });
                                }
                            } else {
                                reader.emit_state(cx);
                            }
                            cx.notify();
                        });
                    },
                )
                .size(px(40.))
                .when(action == 5, |control| {
                    control.child(Icon::MailDelete.element(px(28.), palette.danger))
                })
                .tooltip(move |_, app| tooltip(palette, language.tr(key).into(), app));
            if action == 2 {
                right_toolbar = right_toolbar.child(control);
            } else {
                left_toolbar = left_toolbar.child(control);
            }
        }
        left_toolbar = left_toolbar.child(back.debug_selector(|| "reader-back".into()));
        for (index, (id, key, icon, kind)) in [
            (
                "reader-toolbar-reply",
                "mail.reader.reply",
                Icon::Reply,
                ComposeKind::Reply,
            ),
            (
                "reader-toolbar-forward",
                "mail.reader.forward",
                Icon::Forward,
                ComposeKind::Forward,
            ),
        ]
        .into_iter()
        .enumerate()
        {
            if index == 1 {
                let mut reactions = Button::new("reader-reactions", "");
                reactions.icon = Some(Icon::MailSmile);
                reactions.disabled = true;
                right_toolbar = right_toolbar.child(
                    reactions
                        .render_with_icon_size(palette, None, px(28.), |_, _| {})
                        .size(px(40.))
                        .tooltip(move |_, app| {
                            tooltip(palette, language.tr("mail.reader.reactions").into(), app)
                        }),
                );
            }
            let entity = entity.clone();
            let mut button = Button::new(id, "");
            button.icon = Some(icon);
            right_toolbar = right_toolbar.child(
                button
                    .render_with_icon_size(
                        palette,
                        Some(&self.focus[index + 11]),
                        px(28.),
                        move |_, app| {
                            let _ = entity.update(app, |reader, cx| reader.compose(kind, cx));
                        },
                    )
                    .size(px(40.))
                    .tooltip(move |_, app| tooltip(palette, language.tr(key).into(), app)),
            );
        }
        root = root.child(
            div()
                .w_full()
                .flex()
                .justify_between()
                .child(left_toolbar)
                .child(right_toolbar),
        );
        let mut content = self.message_content(palette, &message);
        let invitation_status = match self.invitation {
            InvitationState::Pending => "mail.reader.invitation",
            InvitationState::Sending => "mail.reader.sending",
            InvitationState::Accepted => "mail.reader.accepted",
            InvitationState::Declined => "mail.reader.declined",
            InvitationState::Failed => "mail.reader.invite_error",
        };
        let mut invitation = div()
            .p(px(19.))
            .rounded(px(8.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.card.opacity(0.35))
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(Icon::Calendar.element(px(24.), palette.accent))
                    .child(
                        label(
                            palette,
                            TextRole::Heading,
                            language.tr("mail.reader.invitation_title"),
                        )
                        .line_height(px(20.)),
                    ),
            )
            .child(
                div().flex().flex_col().gap(px(8.)).children(
                    language
                        .tr("mail.reader.invitation_details")
                        .split('\n')
                        .enumerate()
                        .map(|(index, line)| {
                            label(palette, TextRole::Body, line.to_owned())
                                .line_height(px(17.))
                                .text_color(if index == 2 {
                                    palette.accent
                                } else {
                                    palette.text_secondary
                                })
                        }),
                ),
            )
            .when(self.invitation != InvitationState::Pending, |card| {
                card.child(label(
                    palette,
                    TextRole::Label,
                    language.tr(invitation_status),
                ))
            });
        if matches!(
            self.invitation,
            InvitationState::Pending | InvitationState::Failed
        ) {
            let mut actions = div().flex().gap(px(8.));
            for (index, (id, key, accepted)) in [
                ("invite-accept", "mail.reader.accept", true),
                ("invite-decline", "mail.reader.decline", false),
            ]
            .into_iter()
            .enumerate()
            {
                let entity = entity.clone();
                let mut button = Button::new(id, language.tr(key));
                button.appearance = ButtonAppearance::Ghost;
                actions = actions.child(
                    button
                        .render(palette, Some(&self.focus[index + 13]), move |_, app| {
                            let _ = entity.update(app, |reader, cx| {
                                let fail = reader.invitation == InvitationState::Pending;
                                let revision = reader.revision;
                                let id = reader.message.as_ref().map(|message| message.id.clone());
                                reader.invitation = InvitationState::Sending;
                                cx.notify();
                                cx.spawn(async move |reader, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(600))
                                        .await;
                                    let _ = reader.update(cx, |reader, cx| {
                                        if reader.revision == revision
                                            && reader.invitation == InvitationState::Sending
                                            && reader.message.as_ref().map(|message| &message.id)
                                                == id.as_ref()
                                        {
                                            reader.invitation = if fail {
                                                InvitationState::Failed
                                            } else if accepted {
                                                InvitationState::Accepted
                                            } else {
                                                InvitationState::Declined
                                            };
                                            cx.notify();
                                        }
                                    });
                                })
                                .detach();
                            });
                        })
                        .h(px(40.))
                        .px(px(16.))
                        .border_1()
                        .border_color(palette.border)
                        .debug_selector(move || id.into()),
                );
            }
            invitation = invitation.child(actions);
        }
        let body_text = if message.id == "demo-4" {
            format!("{}\n\n", message.body).repeat(30)
        } else {
            message.body.clone()
        };
        let body = Self::body(palette, &body_text);
        content = if message.id == "demo-2" {
            content.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(invitation)
                    .child(body),
            )
        } else {
            content.child(body)
        };
        let file_detail = match self.file {
            FileState::Ready => "1.2 MB",
            FileState::Downloading => language.tr("mail.reader.downloading"),
            FileState::Failed => language.tr("mail.reader.download_error"),
            FileState::Downloaded => language.tr("mail.reader.downloaded"),
        };
        let file_label = if self.file == FileState::Failed {
            language.tr("mail.reader.retry")
        } else {
            language.tr("mail.reader.download")
        };
        let file_entity = entity.clone();
        if message.id == "demo-3" {
            content = content.child(
                div()
                    .id("reader-file-wrap")
                    .debug_selector(|| "reader-file".into())
                    .w(px(240.))
                    .child(attachment_card_focused(
                        "reader-file",
                        "workspace-review.pdf".into(),
                        file_detail.into(),
                        file_label,
                        (
                            matches!(self.file, FileState::Downloading | FileState::Downloaded),
                            Some(&self.focus[7]),
                        ),
                        palette,
                        move |_, app| {
                            let _ = file_entity.update(app, |reader, cx| {
                                let fail = reader.file == FileState::Ready;
                                let revision = reader.revision;
                                let id = reader.message.as_ref().map(|message| message.id.clone());
                                reader.file = FileState::Downloading;
                                cx.notify();
                                cx.spawn(async move |reader, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(500))
                                        .await;
                                    let _ = reader.update(cx, |reader, cx| {
                                        if reader.revision == revision
                                            && reader.file == FileState::Downloading
                                            && reader.message.as_ref().map(|message| &message.id)
                                                == id.as_ref()
                                        {
                                            reader.file = if fail {
                                                FileState::Failed
                                            } else {
                                                FileState::Downloaded
                                            };
                                            cx.notify();
                                        }
                                    });
                                })
                                .detach();
                            });
                        },
                    )),
            );
        }
        let mut footer = div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .when(message.id != "demo-1" && message.id != "demo-2", |row| {
                row.justify_end()
            });
        if message.id == "demo-1" || message.id == "demo-2" {
            let thread_entity = entity.clone();
            let title = language.tr(if self.thread_open {
                "mail.reader.hide_thread"
            } else {
                "mail.reader.show_thread"
            });
            let thread = Button::new(
                "reader-thread",
                if message.id == "demo-2" { "4" } else { title },
            );
            footer = footer.child(
                thread
                    .render(palette, Some(&self.focus[15]), move |_, app| {
                        let _ = thread_entity.update(app, |reader, cx| {
                            reader.thread_open = !reader.thread_open;
                            cx.notify();
                        });
                    })
                    .when(message.id == "demo-2", |button| {
                        button
                            .h(px(28.))
                            .px(px(8.))
                            .child(Icon::ChevronDown.element(px(20.), palette.icon))
                    })
                    .tooltip(move |_, app| tooltip(palette, title.into(), app))
                    .debug_selector(|| "reader-thread".into()),
            );
        }
        footer = footer.child(self.reply_actions(
            palette,
            ["reader-reply", "reader-reply-all", "reader-forward"],
            8,
            cx,
        ));
        content = content.child(footer);
        if self.thread_open && message.id == "demo-1" {
            content = content.child(label(
                palette,
                TextRole::Body,
                language.tr("mail.reader.previous_message"),
            ));
        }
        if self.thread_open && message.id == "demo-2" {
            for (index, (body_key, ids, focus_start)) in [
                (
                    "mail.reader.chain_first",
                    [
                        "reader-chain-1-reply",
                        "reader-chain-1-reply-all",
                        "reader-chain-1-forward",
                    ],
                    16,
                ),
                (
                    "mail.reader.chain_second",
                    [
                        "reader-chain-2-reply",
                        "reader-chain-2-reply-all",
                        "reader-chain-2-forward",
                    ],
                    19,
                ),
            ]
            .into_iter()
            .enumerate()
            {
                content = content.child(
                    div()
                        .w_full()
                        .border_t_1()
                        .border_color(palette.border)
                        .pt(px(20.))
                        .flex()
                        .flex_col()
                        .gap(px(20.))
                        .debug_selector(move || format!("reader-chain-{}", index + 1))
                        .child(self.author(palette, &message))
                        .child(Self::body(palette, language.tr(body_key)))
                        .child(self.reply_actions(palette, ids, focus_start, cx)),
                );
            }
        }
        root.child(content)
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests;

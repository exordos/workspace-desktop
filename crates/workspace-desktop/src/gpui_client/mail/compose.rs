//! Общий редактор письма. Рабочий режим передаёт команды почтовой странице, галерея хранит свои данные.

pub(super) mod attachments_live;
mod live;
mod recipients;
mod schedule;

pub(super) use live::ComposeState;

use gpui::{
    Context, Entity, EventEmitter, FocusHandle, IntoElement, Render, Window, div, prelude::*, px,
};

use crate::gpui_client::{
    composer::{Editor, Format},
    preferences::Language,
    ui::{
        Button, ButtonAppearance, DateTimePicker, Icon, Palette, PickerOptions, TextInput,
        TextInputChanged, TextInputSubmitted, TextRole, TimePrecision, label,
    },
};

/// Начальные данные ответа или пересылки, принадлежащие редактору.
#[derive(Clone, Default)]
pub(crate) struct ComposeDraft {
    pub(crate) to: Vec<String>,  // Адреса основных получателей.
    pub(crate) cc: Vec<String>,  // Адреса копии.
    pub(crate) bcc: Vec<String>, // Адреса скрытой копии.
    pub(crate) subject: String,  // Тема письма.
    pub(crate) body: String,     // Начальный текст ответа или пересылки.
}

/// Способ открытия локального черновика.
#[derive(Clone)]
pub(crate) enum ComposeMode {
    New,                    // Новое пустое письмо.
    Reply(ComposeDraft),    // Ответ автору.
    ReplyAll(ComposeDraft), // Ответ всем получателям.
    Forward(ComposeDraft),  // Пересылка с новым адресатом.
}

/// Состояние тестового вложения.
#[derive(Clone)]
struct Attachment {
    id: usize,    // Не меняется при удалении других файлов.
    name: String, // Название файла для отображения.
    failed: bool, // Тестовая ошибка загрузки, допускающая повтор.
}

/// Изменение видимости редактора, за которым следит экран почты.
pub(crate) enum ComposeEvent {
    Closed,                   // Диалог закрыт и фокус можно вернуть вызвавшему элементу.
    Minimized,                // Свёрнутый вид изменился и родитель обновляет модальный слой.
    Edited,                   // Изменились поля серверного черновика.
    Save,                     // Запросить сохранение текущей версии.
    Close,                    // Сохранить текущую версию и закрыть редактор после подтверждения.
    Send,                     // Сохранить последнюю версию и поставить отправку в очередь.
    Delete,                   // Удалить серверный черновик.
    Delivery,                 // Сверить состояние отправки по прежнему UUID.
    ReloadDraft,              // Прочитать текущую версию черновика после конфликта.
    AttachFiles,              // Выбрать файлы для вложения.
    RemoveAttachment(String), // URN, который нужно убрать из черновика.
}

/// Редактор принадлежит экрану почты и хранит изменения при сворачивании.
pub(crate) struct MailCompose {
    language: Language,                       // Язык аккаунта письма.
    mode: ComposeMode,                        // Режим определяет заголовок.
    visible: bool,                            // Закрытый редактор не рисует диалог.
    maximized: bool,                          // Расширенный редактор занимает доступное окно.
    minimized: bool,                          // Свёрнутый редактор сохраняет поля.
    expanded: bool,                           // Дополнительные поля копии раскрыты.
    options: bool,                            // Открыто меню дополнительных способов отправки.
    invalid: bool, // Последняя проверка адреса или письма обнаружила ошибку.
    sent: bool,    // Тестовая отправка завершена, повтор недоступен.
    inputs: [Entity<TextInput>; 3], // Незавершённый ввод To, Cc и Bcc.
    recipients: [Vec<String>; 3], // Подтверждённые адреса по группам.
    subject: Entity<TextInput>, // Тема письма.
    body: Entity<Editor>, // Общий многострочный редактор с системным вводом.
    attachments: Vec<Attachment>, // Фиксированные демонстрационные файлы.
    sender_index: usize, // Выбранный демонстрационный отправитель.
    next_attachment: usize, // Следующий уникальный номер тестового файла.
    picker: Option<Entity<DateTimePicker>>, // Локальный выбор даты и времени.
    scheduled: Option<chrono::NaiveDateTime>, // Подтверждённое местное время без отправки.
    region: FocusHandle, // Граница обхода фокуса внутри диалога.
    close_focus: FocusHandle, // Запасная цель обратного обхода.
    first_frame: bool, // При открытии фокус переходит к первому получателю.
    live: Option<live::Presentation>, // Подтверждённый отправитель и состояние серверного редактора.
    attachment_urns: Vec<String>,     // Подтверждённые вложения рабочего черновика.
    attachment_cards: attachments_live::ComposeAttachmentCards, // Метаданные и ход загрузки вложений.
}

impl EventEmitter<ComposeEvent> for MailCompose {}

impl MailCompose {
    /// Создаёт открытый редактор для указанного сценария.
    pub(crate) fn new(mode: ComposeMode, language: Language, cx: &mut Context<Self>) -> Self {
        let inputs = ["mail-compose-to", "mail-compose-cc", "mail-compose-bcc"].map(|id| {
            let input = cx.new(|cx| {
                TextInput::new(
                    id,
                    language.tr("mail.compose.recipientPlaceholder"),
                    false,
                    cx,
                )
                .unframed()
            });
            cx.subscribe(&input, |view, _, _: &TextInputChanged, cx| view.edited(cx))
                .detach();
            input
        });
        for (index, input) in inputs.iter().enumerate() {
            cx.subscribe(input, move |view, _, _: &TextInputSubmitted, cx| {
                view.commit_address(index, cx);
            })
            .detach();
        }
        let subject = cx.new(|cx| {
            TextInput::new(
                "mail-compose-subject",
                language.tr("mail.compose.subjectPlaceholder"),
                false,
                cx,
            )
            .unframed()
        });
        let body = cx.new(Editor::for_conversation);
        cx.subscribe(&subject, |view, _, _: &TextInputChanged, cx| {
            view.edited(cx)
        })
        .detach();
        cx.observe(&body, |view, _, cx| view.edited(cx)).detach();
        let mut view = Self {
            language,
            mode: ComposeMode::New,
            visible: true,
            maximized: false,
            minimized: false,
            expanded: false,
            options: false,
            invalid: false,
            sent: false,
            inputs,
            recipients: Default::default(),
            subject,
            body,
            attachments: Vec::new(),
            sender_index: 0,
            next_attachment: 1,
            picker: None,
            scheduled: None,
            region: cx.focus_handle(),
            close_focus: cx.focus_handle(),
            first_frame: true,
            live: None,
            attachment_urns: Vec::new(),
            attachment_cards: Default::default(),
        };
        view.open(mode, language, cx);
        view
    }

    /// Создаёт закрытый редактор для последующего открытия экраном.
    pub(crate) fn closed(language: Language, cx: &mut Context<Self>) -> Self {
        let mut view = Self::new(ComposeMode::New, language, cx);
        view.visible = false;
        view
    }

    /// Открывает новый независимый черновик и заменяет предыдущее содержимое.
    pub(crate) fn open(&mut self, mode: ComposeMode, language: Language, cx: &mut Context<Self>) {
        let draft = match &mode {
            ComposeMode::New => ComposeDraft::default(),
            ComposeMode::Reply(d) | ComposeMode::ReplyAll(d) | ComposeMode::Forward(d) => d.clone(),
        };
        self.language = language;
        self.mode = mode;
        self.visible = true;
        self.first_frame = true;
        self.sender_index = 0;
        self.minimized = false;
        self.maximized = false;
        self.expanded = !draft.cc.is_empty() || !draft.bcc.is_empty();
        self.options = false;
        self.invalid = false;
        self.sent = false;
        self.recipients = [draft.to, draft.cc, draft.bcc];
        self.attachments.clear();
        self.attachment_urns.clear();
        self.attachment_cards = Default::default();
        self.next_attachment = 1;
        self.picker = None;
        self.scheduled = None;
        for input in &self.inputs {
            input.update(cx, TextInput::clear);
        }
        self.subject
            .update(cx, |input, cx| input.set_text(&draft.subject, cx));
        self.body
            .update(cx, |body, cx| body.show_reply(&draft.body, cx));
        cx.notify();
    }

    /// Разворачивает текущий черновик без изменения его содержимого.
    pub(crate) fn restore(&mut self, cx: &mut Context<Self>) {
        if self.visible && self.minimized {
            self.minimized = false;
            self.first_frame = true;
            cx.emit(ComposeEvent::Minimized);
            cx.notify();
        }
    }

    /// Сообщает родителю, открыт ли редактор, включая свёрнутое состояние.
    pub(crate) fn is_visible(&self) -> bool {
        self.visible
    }

    /// Сообщает, свёрнут ли открытый черновик.
    pub(crate) fn is_minimized(&self) -> bool {
        self.minimized
    }

    /// Добавляет введённый адрес в нужную группу, сохраняя неверный ввод.
    fn commit_address(&mut self, index: usize, cx: &mut Context<Self>) {
        let address = self.inputs[index].read(cx).text().trim().to_string();
        if address.is_empty() {
            return;
        }
        let valid = valid_address(&address);
        let duplicate = self.recipients[index]
            .iter()
            .any(|value| value.eq_ignore_ascii_case(&address));
        self.invalid = !valid || duplicate;
        if valid && !duplicate {
            self.recipients[index].push(address);
            self.inputs[index].update(cx, TextInput::clear);
            self.edited(cx);
        }
        cx.notify();
    }

    /// Проверяет локальные поля и показывает результат тестовой отправки.
    fn send(&mut self, cx: &mut Context<Self>) {
        if self.sent {
            return;
        }
        for index in 0..3 {
            self.commit_address(index, cx);
        }
        let has_pending = self
            .inputs
            .iter()
            .any(|input| !input.read(cx).text().trim().is_empty());
        self.invalid = has_pending
            || self.recipients.iter().all(Vec::is_empty)
            || self.body.read(cx).text().trim().is_empty();
        if !self.invalid {
            self.sent = true;
        }
        cx.notify();
    }
}

/// Проверяет минимальную форму адреса без предположений об адресной книге.
fn valid_address(address: &str) -> bool {
    let Some((local, domain)) = address.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !address.chars().any(char::is_whitespace)
        && !domain.contains('@')
}

/// Рисует компактное действие с подсказкой о его назначении.
fn icon_button(
    id: impl Into<gpui::ElementId>,
    icon: Icon,
    title: &'static str,
    enabled: bool,
    palette: Palette,
    action: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let mut button = Button::new(id, "");
    button.icon = Some(icon);
    button.appearance = ButtonAppearance::Ghost;
    button.disabled = !enabled;
    // В макете все пиктограммы панели используют цвет вторичных значков.
    let mut button_palette = palette;
    button_palette.text = palette.icon;
    button_palette.disabled = palette.icon;
    let icon_size = if matches!(
        icon,
        Icon::MailComposeMinimize | Icon::MailComposePanZoom | Icon::MailComposeClose
    ) {
        px(28.)
    } else {
        px(24.)
    };
    button
        .render_with_icon_size(button_palette, None, icon_size, action)
        .h(px(24.))
        .w(px(24.))
        .min_w(px(24.))
        .p_0()
        .tooltip(move |_, cx| crate::gpui_client::ui::popup::tooltip(palette, title.into(), cx))
}

/// Рисует текстовое действие строки темы с обычным начертанием.
fn text_action(
    id: &'static str,
    title: &'static str,
    palette: Palette,
    action: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    crate::gpui_client::ui::activate(
        div()
            .id(id)
            .h(px(19.))
            .flex()
            .items_center()
            .child(label(palette, TextRole::Body, title).text_color(palette.icon)),
        None,
        palette,
        action,
    )
}

impl Render for MailCompose {
    /// Показывает диалог или пустой элемент после закрытия.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        if !self.visible {
            return div();
        }
        if std::mem::take(&mut self.first_frame) {
            self.inputs[0].read(cx).focus(window);
        }
        let title = match self.mode {
            ComposeMode::New => "mail.compose.new",
            ComposeMode::Reply(_) => "mail.compose.reply",
            ComposeMode::ReplyAll(_) => "mail.compose.replyAll",
            ComposeMode::Forward(_) => "mail.compose.forward",
        };
        let target = cx.entity().downgrade();
        let toggle = target.clone();
        let close = target.clone();
        let maximize = target.clone();
        let mut header = div().flex().items_center().justify_between().child(label(
            palette,
            TextRole::Heading,
            self.language.tr(title),
        ));
        header = header.child(
            div()
                .flex()
                .gap(px(8.))
                .child(
                    icon_button(
                        "mail-compose-minimize",
                        Icon::MailComposeMinimize,
                        self.language.tr(if self.minimized {
                            "mail.compose.restore"
                        } else {
                            "mail.compose.minimize"
                        }),
                        true,
                        palette,
                        move |_, app| {
                            let _ = toggle.update(app, |view, cx| {
                                view.minimized = !view.minimized;
                                cx.emit(ComposeEvent::Minimized);
                                cx.notify();
                            });
                        },
                    )
                    .h(px(28.))
                    .w(px(28.))
                    .debug_selector(|| "mail-compose-minimize".into()),
                )
                .when(!self.minimized, |row| {
                    row.child(
                        icon_button(
                            "mail-compose-maximize",
                            Icon::MailComposePanZoom,
                            self.language.tr(if self.maximized {
                                "mail.compose.normalSize"
                            } else {
                                "mail.compose.maximize"
                            }),
                            true,
                            palette,
                            move |_, app| {
                                let _ = maximize.update(app, |view, cx| {
                                    view.maximized = !view.maximized;
                                    cx.notify();
                                });
                            },
                        )
                        .h(px(28.))
                        .w(px(28.)),
                    )
                })
                .child(
                    icon_button(
                        "mail-compose-close",
                        Icon::MailComposeClose,
                        self.language.tr("mail.compose.close"),
                        true,
                        palette,
                        move |_, app| {
                            let _ = close.update(app, |view, cx| {
                                view.request_close(cx);
                            });
                        },
                    )
                    .h(px(28.))
                    .w(px(28.))
                    .track_focus(&self.close_focus)
                    .debug_selector(|| "mail-compose-close".into()),
                ),
        );
        let mut frame = div()
            .id("mail-compose-dialog")
            .debug_selector(|| "mail-compose-dialog".into())
            .track_focus(&self.region)
            .tab_group()
            .capture_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "tab"
                    && !event.keystroke.modifiers.control
                    && !event.keystroke.modifiers.alt
                    && !event.keystroke.modifiers.platform
                {
                    cx.stop_propagation();
                    if event.keystroke.modifiers.shift {
                        window.focus_prev();
                        if !view.region.contains_focused(window, cx) {
                            view.close_focus.focus(window);
                        }
                    } else {
                        window.focus_next();
                        if !view.region.contains_focused(window, cx) {
                            view.region.focus(window);
                            window.focus_next();
                        }
                    }
                }
            }))
            .on_key_down(cx.listener(|view, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if view.picker.is_some() {
                        view.picker = None;
                        view.inputs[0].read(cx).focus(window);
                    } else if view.options {
                        view.options = false;
                    } else {
                        view.request_close(cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .w(if self.minimized {
                (window.viewport_size().width - px(24.)).clamp(px(0.), px(380.))
            } else if self.maximized {
                (window.viewport_size().width - px(24.)).max(px(0.))
            } else {
                px(762.)
            })
            .max_w_full()
            .h(if self.maximized {
                (window.viewport_size().height - px(24.)).max(px(0.))
            } else {
                (window.viewport_size().height - px(24.)).min(px(700.))
            })
            .overflow_y_scroll()
            .p(px(20.))
            .flex()
            .flex_col()
            .gap_3()
            .text_color(palette.text)
            .bg(palette.surface)
            .border_1()
            .border_color(palette.border)
            .rounded(px(12.))
            .child(header.h(px(28.)).flex_none().mb(px(8.)));
        if self.minimized {
            return div().child(frame.h_auto());
        }
        if self.live.is_some() {
            return div().child(self.live_form(frame, palette, cx));
        }
        if self.picker.is_some() {
            return div().child(frame.child(self.render_schedule(palette, cx)));
        }
        frame = frame.child(self.recipient_row(0, palette, cx));
        if self.expanded {
            frame = frame
                .child(self.recipient_row(1, palette, cx))
                .child(self.recipient_row(2, palette, cx));
        }
        let expand = target.clone();
        let sender = target.clone();
        let recipient = self.inputs[0].clone();
        let sender_address = ["workspace@example.com", "team@example.com"][self.sender_index];
        frame = frame.child(
            div()
                .id("mail-compose-subject-row")
                .debug_selector(|| "mail-compose-subject-row".into())
                .flex()
                .items_center()
                .gap(px(12.))
                .h(px(19.))
                .overflow_hidden()
                .child(
                    label(
                        palette,
                        TextRole::Body,
                        self.language.tr("mail.compose.subject"),
                    )
                    .text_color(palette.icon),
                )
                .child(div().flex_1().child(self.subject.clone()))
                .child(text_action(
                    "mail-compose-expand-addresses",
                    self.language.tr(if self.expanded {
                        "mail.compose.hideCopies"
                    } else {
                        "mail.compose.showCopies"
                    }),
                    palette,
                    move |_, app| {
                        let _ = expand.update(app, |view, cx| {
                            view.expanded = !view.expanded;
                            cx.notify();
                        });
                    },
                ))
                .child(
                    text_action(
                        "mail-compose-from",
                        self.language.tr("mail.compose.from"),
                        palette,
                        move |_, app| {
                            let _ = sender.update(app, |view, cx| {
                                view.sender_index = 1 - view.sender_index;
                                cx.notify();
                            });
                        },
                    )
                    .tooltip(move |_, cx| {
                        crate::gpui_client::ui::popup::tooltip(palette, sender_address.into(), cx)
                    })
                    .debug_selector(|| "mail-compose-from".into()),
                )
                .child(text_action(
                    "mail-compose-focus-to",
                    self.language.tr("mail.compose.to"),
                    palette,
                    move |window, app| {
                        recipient.read(app).focus(window);
                    },
                )),
        );
        let add = target.clone();
        let editor = self.body.clone();
        let mut insert = div()
            .id("mail-compose-insert-row")
            .debug_selector(|| "mail-compose-insert-row".into())
            .flex()
            .items_center()
            .gap(px(12.))
            .child(icon_button(
                "mail-compose-add-attachment",
                Icon::MailComposeAttach,
                self.language.tr("mail.compose.addTestFile"),
                true,
                palette,
                move |_, app| {
                    let _ = add.update(app, |view, cx| {
                        let id = view.next_attachment;
                        view.next_attachment += 1;
                        view.attachments.push(Attachment {
                            id,
                            name: format!("document-{id}.pdf"),
                            failed: id % 2 == 0,
                        });
                        cx.notify();
                    });
                },
            ))
            .child(icon_button(
                "mail-compose-insert-link",
                Icon::MailComposeLink,
                self.language.tr("mail.compose.link"),
                true,
                palette,
                move |_, app| {
                    editor.update(app, |editor, cx| editor.apply_format(Format::Link, cx));
                },
            ));
        for (index, icon) in [
            Icon::MailComposeDrive,
            Icon::MailComposeCalendarAdd,
            Icon::MailComposeEmoji,
            Icon::MailComposeMention,
            Icon::MailComposeImages,
            Icon::MailComposeInkPen,
            Icon::MailComposeSchedule,
        ]
        .into_iter()
        .enumerate()
        {
            insert = insert.child(icon_button(
                ("mail-compose-insert-unavailable", index),
                icon,
                self.language.tr("mail.compose.insertUnavailable"),
                false,
                palette,
                |_, _| {},
            ));
        }
        frame = frame.child(
            div()
                .border_t_1()
                .border_color(palette.border)
                .pt(px(11.))
                .child(insert),
        );
        let mut files = div()
            .id("mail-compose-files")
            .debug_selector(|| "mail-compose-files".into())
            .flex()
            .flex_wrap()
            .gap_2();
        for (index, attachment) in self.attachments.iter().enumerate() {
            let action = target.clone();
            let failed = attachment.failed;
            files = files.child(super::attachment::attachment_card(
                ("mail-compose-file", attachment.id),
                attachment.name.clone(),
                self.language
                    .tr(if failed {
                        "mail.compose.fileFailed"
                    } else {
                        "mail.compose.fileReady"
                    })
                    .to_string(),
                self.language.tr(if failed {
                    "mail.compose.retry"
                } else {
                    "mail.compose.remove"
                }),
                false,
                palette,
                move |_, app| {
                    let _ = action.update(app, |view, cx| {
                        if failed {
                            view.attachments[index].failed = false;
                        } else {
                            view.attachments.remove(index);
                        }
                        cx.notify();
                    });
                },
            ));
            if failed {
                let remove = target.clone();
                frame = frame.child(
                    Button::new(
                        ("mail-compose-remove-file", attachment.id),
                        self.language.tr("mail.compose.remove"),
                    )
                    .render(palette, None, move |_, app| {
                        let _ = remove.update(app, |view, cx| {
                            view.attachments.remove(index);
                            cx.notify();
                        });
                    }),
                );
            }
        }
        if !self.attachments.is_empty() {
            frame = frame.child(files);
        }
        // Размеры и порядок групп повторяют панель письма в макете.
        let mut formats = div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .h(px(24.))
            .flex_none();
        for (index, (icon, format, group)) in [
            (Some(Icon::MailComposeFormatSize), None, true),
            (None, None, true),
            (Some(Icon::MailComposeBold), Some(Format::Bold), false),
            (Some(Icon::MailComposeItalic), Some(Format::Italic), false),
            (Some(Icon::MailComposeUnderline), None, false),
            (Some(Icon::MailComposeStrike), Some(Format::Strike), false),
            (Some(Icon::MailComposeColor), None, true),
            (None, None, false),
            (Some(Icon::MailComposeAlignCenter), None, true),
            (Some(Icon::MailComposeIndentDecrease), None, false),
            (Some(Icon::MailComposeIndentIncrease), None, false),
            (
                Some(Icon::MailComposeNumbered),
                Some(Format::NumberedList),
                false,
            ),
            (
                Some(Icon::MailComposeBulleted),
                Some(Format::BulletedList),
                false,
            ),
            (None, None, false),
            (Some(Icon::MailComposeQuote), Some(Format::Quote), false),
            (Some(Icon::MailComposeCode), Some(Format::CodeBlock), false),
            (Some(Icon::MailComposeFunction), None, false),
            (None, None, false),
            (Some(Icon::MailComposePoll), None, false),
            (Some(Icon::MailComposeChecklist), None, false),
        ]
        .into_iter()
        .enumerate()
        {
            if icon.is_none() && !group {
                formats = formats.child(div().w(px(1.)).h(px(24.)).bg(palette.border));
                continue;
            }
            let editor = self.body.clone();
            let title = self.language.tr(match format {
                Some(Format::Bold) => "mail.compose.bold",
                Some(Format::Italic) => "mail.compose.italic",
                Some(Format::Strike) => "mail.compose.strike",
                Some(Format::NumberedList) => "mail.compose.numbered",
                Some(Format::BulletedList) => "mail.compose.bullets",
                Some(Format::Quote) => "mail.compose.quote",
                Some(Format::CodeBlock) => "mail.compose.code",
                _ => "mail.compose.insertUnavailable",
            });
            let mut item = div().flex().items_center().h(px(24.));
            if let Some(icon) = icon {
                item = item.child(
                    icon_button(
                        ("mail-compose-format", index),
                        icon,
                        title,
                        format.is_some(),
                        palette,
                        move |_, app| {
                            if let Some(format) = format {
                                editor.update(app, |editor, cx| editor.apply_format(format, cx));
                            }
                        },
                    )
                    .when(index == 2, |button| {
                        button.debug_selector(|| "mail-compose-format-bold".into())
                    }),
                );
            } else {
                let title = self.language.tr("mail.compose.insertUnavailable");
                item = item.child(
                    div()
                        .id("mail-compose-font-size-value")
                        .w(px(24.))
                        .text_size(px(14.))
                        .text_color(palette.icon)
                        .child("15")
                        .tooltip(move |_, cx| {
                            crate::gpui_client::ui::popup::tooltip(palette, title.into(), cx)
                        }),
                );
            }
            if group {
                item = item.child(icon_button(
                    ("mail-compose-format-menu", index),
                    Icon::MailComposeArrowDown,
                    self.language.tr("mail.compose.insertUnavailable"),
                    false,
                    palette,
                    |_, _| {},
                ));
            }
            formats = formats.child(item);
        }
        frame = frame.child(
            div()
                .border_t_1()
                .border_color(palette.border)
                .pt(px(11.))
                .child(formats),
        );
        frame = frame.child(div().flex_1().min_h(px(80.)).child(self.body.clone()));
        if self.invalid {
            frame = frame.child(
                label(
                    palette,
                    TextRole::Label,
                    self.language.tr("mail.compose.invalid"),
                )
                .text_color(palette.danger),
            );
        }
        if self.sent {
            frame = frame.child(label(
                palette,
                TextRole::Label,
                self.language.tr("mail.compose.sent"),
            ));
        }
        frame = frame.child(self.render_schedule(palette, cx));
        let send = target.clone();
        let mut send_button = Button::new(
            "mail-compose-send",
            self.language.tr("mail.compose.sendAll"),
        );
        send_button.appearance = ButtonAppearance::Primary;
        send_button.icon = Some(Icon::MailSend);
        send_button.disabled = self.sent;
        let options = target.clone();
        let discard = target.clone();
        let options_title = self.language.tr("mail.compose.options");
        let mut options_button = Button::new("mail-compose-send-options", "");
        options_button.icon = Some(Icon::MailComposeSplitArrow);
        options_button.appearance = ButtonAppearance::Primary;
        let mut discard_button = Button::new(
            "mail-compose-discard",
            self.language.tr("mail.compose.remove"),
        );
        discard_button.icon = Some(Icon::MailDelete);
        let mut discard_palette = palette;
        discard_palette.text = palette.danger;
        frame = frame.child(
            div()
                .flex()
                .items_center()
                .child(
                    div()
                        .id("mail-compose-split")
                        .debug_selector(|| "mail-compose-split".into())
                        .flex()
                        .gap(px(1.))
                        .rounded(px(8.))
                        .overflow_hidden()
                        .child(
                            send_button
                                .render_with_icon_size(palette, None, px(28.), move |_, app| {
                                    let _ = send.update(app, |view, cx| view.send(cx));
                                })
                                .w(px(179.))
                                .h(px(40.))
                                .debug_selector(|| "mail-compose-send-part".into())
                                .rounded_none()
                                .rounded_l(px(8.)),
                        )
                        .child(
                            options_button
                                .render_with_icon_size(palette, None, px(28.), move |_, app| {
                                    let _ = options.update(app, |view, cx| {
                                        view.options = !view.options;
                                        cx.notify();
                                    });
                                })
                                .w(px(44.))
                                .h(px(40.))
                                .debug_selector(|| "mail-compose-options-part".into())
                                .rounded_none()
                                .rounded_r(px(8.))
                                .tooltip(move |_, cx| {
                                    crate::gpui_client::ui::popup::tooltip(
                                        palette,
                                        options_title.into(),
                                        cx,
                                    )
                                }),
                        ),
                )
                .child(div().flex_1())
                .child(
                    discard_button
                        .render_with_icon_size(discard_palette, None, px(28.), move |_, app| {
                            let _ = discard.update(app, |view, cx| {
                                view.visible = false;
                                cx.emit(ComposeEvent::Closed);
                                cx.notify();
                            });
                        })
                        .w(px(123.))
                        .h(px(40.)),
                ),
        );
        div().child(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "gpui-test")]
    use gpui::{Modifiers, TestAppContext};
    /// Заполненный редактор сохраняет размеры макета и прямой шов кнопки отправки.
    #[cfg(feature = "gpui-test")]
    #[gpui::test]
    fn filled_compose_geometry(cx: &mut TestAppContext) {
        let (compose, ui) =
            cx.add_window_view(|_, cx| MailCompose::new(ComposeMode::New, Language::Ru, cx));
        ui.simulate_resize(gpui::size(px(1920.), px(1080.)));
        ui.update(|_, app| {
            compose.update(app, |view, cx| {
                view.recipients[0] = vec![
                    "a@example.com".into(),
                    "b@example.com".into(),
                    "c@example.com".into(),
                ];
                view.attachments = vec![
                    Attachment {
                        id: 1,
                        name: "one.pdf".into(),
                        failed: false,
                    },
                    Attachment {
                        id: 2,
                        name: "two.pdf".into(),
                        failed: false,
                    },
                ];
                cx.notify();
            });
        });
        ui.run_until_parked();
        let dialog = ui.debug_bounds("mail-compose-dialog").expect("диалог");
        let input = ui
            .debug_bounds("mail-compose-recipient-box-0")
            .expect("поле адресата");
        let split = ui.debug_bounds("mail-compose-split").expect("отправка");
        let send = ui
            .debug_bounds("mail-compose-send-part")
            .expect("основная кнопка");
        let options = ui
            .debug_bounds("mail-compose-options-part")
            .expect("варианты отправки");
        let bold = ui
            .debug_bounds("mail-compose-format-bold")
            .expect("жирный текст");
        let subject = ui.debug_bounds("mail-compose-subject-row").expect("тема");
        let insert = ui.debug_bounds("mail-compose-insert-row").expect("вставка");
        let files = ui.debug_bounds("mail-compose-files").expect("вложения");
        assert_eq!(dialog.size, gpui::size(px(762.), px(700.)));
        assert_eq!(input.size, gpui::size(px(720.), px(40.)));
        assert_eq!(input.origin.y - dialog.origin.y, px(89.));
        assert_eq!(subject.origin.y - dialog.origin.y, px(197.));
        assert_eq!(insert.origin.y - dialog.origin.y, px(240.));
        assert_eq!(files.origin.y - dialog.origin.y, px(276.));
        assert_eq!(bold.origin.y - dialog.origin.y, px(356.));
        assert_eq!(split.size, gpui::size(px(224.), px(40.)));
        assert_eq!(split.origin.y - dialog.origin.y, px(639.));
        assert_eq!(send.size, gpui::size(px(179.), px(40.)));
        assert_eq!(options.size, gpui::size(px(44.), px(40.)));
        assert_eq!(options.origin.x - (send.origin.x + send.size.width), px(1.));
        assert_eq!(bold.size, gpui::size(px(24.), px(24.)));
    }
    /// Неверный и неполный адрес нельзя подтвердить как получателя.
    #[test]
    fn validates_addresses() {
        assert!(valid_address("person@example.com"));
        assert!(!valid_address("person@example"));
        assert!(!valid_address("person @example.com"));
        assert!(!valid_address("person@@example.com"));
    }
    /// Enter в поле адресата добавляет введённый адрес в чипы.
    #[cfg(feature = "gpui-test")]
    #[gpui::test]
    fn enter_commits_recipient(cx: &mut TestAppContext) {
        let (compose, ui) =
            cx.add_window_view(|_, cx| MailCompose::new(ComposeMode::New, Language::Ru, cx));
        ui.update(|window, app| {
            compose.update(app, |view, cx| {
                view.inputs[0].update(cx, |input, cx| input.set_text("person@example.com", cx));
                view.inputs[0].read(cx).focus(window);
            });
        });
        ui.run_until_parked();
        ui.simulate_keystrokes("enter");
        ui.read(|app| {
            let view = compose.read(app);
            assert_eq!(view.recipients[0], ["person@example.com"]);
            assert!(view.inputs[0].read(app).text().is_empty());
        });
    }
    /// Сворачивание сохраняет введённый черновик, а отправку нельзя повторить.
    #[cfg(feature = "gpui-test")]
    #[gpui::test]
    fn draft_survives_minimize_and_send_is_single(cx: &mut TestAppContext) {
        cx.update(TextInput::bind_keys);
        let (compose, ui) =
            cx.add_window_view(|_, cx| MailCompose::new(ComposeMode::New, Language::Ru, cx));
        ui.update(|_, app| {
            compose.update(app, |view, cx| {
                view.inputs[0].update(cx, |field, cx| field.set_text("person@example.com", cx));
                view.commit_address(0, cx);
                view.subject
                    .update(cx, |field, cx| field.set_text("Тема", cx));
                view.body
                    .update(cx, |body, cx| body.show_reply("Текст", cx));
            })
        });
        ui.run_until_parked();
        let bounds = ui
            .debug_bounds("mail-compose-minimize")
            .expect("кнопка сворачивания");
        ui.simulate_click(bounds.center(), Modifiers::none());
        ui.read(|app| {
            let view = compose.read(app);
            assert!(view.minimized);
            assert_eq!(view.subject.read(app).text(), "Тема");
            assert_eq!(view.recipients[0], ["person@example.com"]);
        });
        ui.update(|_, app| {
            compose.update(app, |view, cx| {
                view.send(cx);
                view.send(cx);
                assert!(view.sent);
            })
        });
    }

    /// Кнопка форматирования применяет существующее действие редактора.
    #[cfg(feature = "gpui-test")]
    #[gpui::test]
    fn formatting_uses_shared_editor(cx: &mut TestAppContext) {
        let (compose, ui) =
            cx.add_window_view(|_, cx| MailCompose::new(ComposeMode::New, Language::Ru, cx));
        ui.update(|_, app| {
            compose.update(app, |view, cx| {
                view.body.update(cx, |body, cx| {
                    body.show_reply("Текст", cx);
                    body.apply_format(Format::Bold, cx);
                });
            })
        });
        ui.read(|app| assert!(compose.read(app).body.read(app).text().contains("**")));
    }
    /// Каждая группа сохраняет адрес отдельно, а отправитель переключается в форме.
    #[cfg(feature = "gpui-test")]
    #[gpui::test]
    fn addresses_and_sender_are_interactive(cx: &mut TestAppContext) {
        let (compose, ui) =
            cx.add_window_view(|_, cx| MailCompose::new(ComposeMode::New, Language::Ru, cx));
        ui.update(|_, app| {
            compose.update(app, |view, cx| {
                for (index, address) in ["to@example.com", "cc@example.com", "bcc@example.com"]
                    .into_iter()
                    .enumerate()
                {
                    view.inputs[index].update(cx, |field, cx| field.set_text(address, cx));
                    view.commit_address(index, cx);
                }
            })
        });
        ui.run_until_parked();
        let bounds = ui
            .debug_bounds("mail-compose-from")
            .expect("выбор отправителя");
        ui.simulate_click(bounds.center(), Modifiers::none());
        ui.read(|app| {
            let view = compose.read(app);
            assert_eq!(view.sender_index, 1);
            assert_eq!(view.recipients[0], ["to@example.com"]);
            assert_eq!(view.recipients[1], ["cc@example.com"]);
            assert_eq!(view.recipients[2], ["bcc@example.com"]);
        });
    }
    /// Escape закрывает календарь и сохраняет уже введённый черновик.
    #[cfg(feature = "gpui-test")]
    #[gpui::test]
    fn escape_from_schedule_preserves_draft(cx: &mut TestAppContext) {
        let (compose, ui) =
            cx.add_window_view(|_, cx| MailCompose::new(ComposeMode::New, Language::Ru, cx));
        ui.update(|_, app| {
            compose.update(app, |view, cx| {
                view.subject
                    .update(cx, |field, cx| field.set_text("Сохранённая тема", cx));
                view.options = true;
                cx.notify();
            })
        });
        ui.run_until_parked();
        let bounds = ui
            .debug_bounds("mail-compose-schedule")
            .expect("кнопка выбора времени");
        ui.simulate_click(bounds.center(), Modifiers::none());
        ui.run_until_parked();
        ui.read(|app| assert!(compose.read(app).picker.is_some()));
        ui.simulate_keystrokes("escape");
        ui.run_until_parked();
        ui.read(|app| {
            let view = compose.read(app);
            assert!(view.picker.is_none());
            assert!(view.visible);
            assert_eq!(view.subject.read(app).text(), "Сохранённая тема");
        });
    }
}

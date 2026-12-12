//! Собирает модальную форму простого опроса и хранит подготовленный снимок для повтора.
//! Владелец диалога отправляет снимок и возвращает исход операции.

use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Render, ScrollHandle, SharedString, Subscription,
    Window, div, prelude::*, px,
};
use uuid::Uuid;
use workspace_core::{
    context::{OwnerContext, SessionGeneration},
    messenger::send::{PreparedPoll, SendError},
};

use crate::gpui_client::{
    preferences::Preferences,
    ui::{
        Button, ButtonAppearance, Palette, SURFACE_RADIUS, TextInput, TextInputChanged,
        TextInputSubmitted, TextRole, label,
    },
};

const MIN_OPTIONS: usize = 2;

/// Строка варианта хранит ввод и фокус отдельно от её текущего номера.
struct PollOption {
    id: usize,                    // Постоянный ID строки в пределах диалога.
    input: Entity<TextInput>,     // Введённый текст и фокус поля.
    remove_focus: FocusHandle,    // Цель Tab для кнопки удаления.
    _change: Subscription,        // Пересчитывает снимок при вводе.
    submit: Option<Subscription>, // Передаёт Enter при наличии окна.
}

/// Действие, которое диалог передаёт владельцу разговора.
pub(super) enum PollDialogEvent {
    Submit {
        attempt: Uuid, // Отличает текущий запрос от позднего результата прежней попытки.
        snapshot: PreparedPoll, // Точное тело и идентификаторы для отправки или повтора.
    },
    Close, // Пользователь отменил ввод или сервер подтвердил создание опроса.
}

/// Форма создания опроса для одной конкретной темы.
pub(super) struct PollDialog {
    owner: OwnerContext, // Аккаунт, язык которого используется для подписей формы.
    generation: SessionGeneration, // Вход, в котором пользователь открыл форму.
    stream_id: Uuid,     // Стрим, проверенный перед открытием диалога.
    topic_id: Uuid,      // Явная тема, для которой пользователь открыл форму.
    question: Entity<TextInput>, // Вопрос опроса.
    options: Vec<PollOption>, // Варианты в показываемом порядке.
    next_option_id: usize, // Следующий ID, удалённые ID не переиспользуются.
    scroll: ScrollHandle, // Прокрутка к полю или кнопке в фокусе.
    last_scrolled: Option<FocusHandle>, // Позволяет прокручивать мышью без возврата к полю.
    add_focus: FocusHandle, // Позиция кнопки добавления в порядке Tab.
    candidate: Option<PreparedPoll>, // Подготовленный снимок текущего допустимого ввода.
    last_sent: Option<PreparedPoll>, // Снимок прежней попытки, который можно отправить повторно.
    pending: Option<Uuid>, // Действующая попытка, пока ожидается результат.
    failed: bool,        // Показывает ошибку последней завершённой отправки.
    invalid: bool,       // Все поля заполнены, но их значения не образуют допустимый опрос.
    cancel_focus: FocusHandle, // Стабильная позиция кнопки отмены в порядке Tab.
    send_focus: FocusHandle, // Стабильная позиция отправки в порядке Tab.
    first_frame: bool,   // Ставит первый фокус после открытия модального окна.
    _question_change: Subscription, // Пересчитывает снимок при изменении вопроса.
    question_submit: Option<Subscription>, // Переводит фокус к первому варианту по Enter.
}

impl EventEmitter<PollDialogEvent> for PollDialog {}

impl PollDialog {
    /// Создаёт незаполненную форму для разрешённой темы исходного аккаунта.
    pub(super) fn new(
        stream_id: Uuid,
        topic_id: Uuid,
        owner: OwnerContext,
        generation: SessionGeneration,
        cx: &mut Context<Self>,
    ) -> Self {
        let question = cx.new(|cx| TextInput::new("composer-poll-question", "", false, cx));
        let question_change = cx.subscribe(&question, |dialog, _, _: &TextInputChanged, cx| {
            dialog.input_changed(cx);
        });
        Self {
            owner,
            generation,
            stream_id,
            topic_id,
            question,
            options: (1..=MIN_OPTIONS)
                .map(|id| Self::new_option(id, cx))
                .collect(),
            next_option_id: MIN_OPTIONS + 1,
            scroll: ScrollHandle::new(),
            last_scrolled: None,
            add_focus: cx.focus_handle().tab_stop(true),
            candidate: None,
            last_sent: None,
            pending: None,
            failed: false,
            invalid: false,
            cancel_focus: cx.focus_handle().tab_stop(true),
            send_focus: cx.focus_handle().tab_stop(true),
            first_frame: true,
            _question_change: question_change,
            question_submit: None,
        }
    }

    /// Создаёт строку с собственным полем и подпиской на ввод.
    fn new_option(id: usize, cx: &mut Context<Self>) -> PollOption {
        let input_id = match id {
            1 => "composer-poll-option-one",
            2 => "composer-poll-option-two",
            _ => "composer-poll-option-input",
        };
        let input = cx.new(|cx| TextInput::new(input_id, "", false, cx));
        let change = cx.subscribe(&input, |dialog, _, _: &TextInputChanged, cx| {
            dialog.input_changed(cx);
        });
        PollOption {
            id,
            input,
            remove_focus: cx.focus_handle().tab_stop(true),
            _change: change,
            submit: None,
        }
    }

    /// Возвращает вопрос и все текущие поля вариантов.
    fn inputs(&self) -> impl Iterator<Item = &Entity<TextInput>> {
        std::iter::once(&self.question).chain(self.options.iter().map(|option| &option.input))
    }

    /// Сохраняет состав формы, пока идёт отправка или ввод через IME.
    fn can_edit_options(&self, cx: &Context<Self>) -> bool {
        !self.is_pending() && !self.inputs().any(|input| input.read(cx).is_composing())
    }

    /// Добавляет пустой вариант в конец и направляет туда фокус.
    fn add_option(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.options.len() == PreparedPoll::MAX_OPTIONS || !self.can_edit_options(cx) {
            return;
        }
        let option = Self::new_option(self.next_option_id, cx);
        self.next_option_id += 1;
        option.input.read(cx).focus(window);
        self.options.push(option);
        // Пустая строка не меняет снимок, но сама форма должна перерисоваться.
        cx.notify();
    }

    /// Удаляет выбранную строку и фокусирует следующую или предыдущую.
    fn remove_option(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        if self.options.len() <= MIN_OPTIONS || !self.can_edit_options(cx) {
            return;
        }
        let Some(index) = self.options.iter().position(|option| option.id == id) else {
            return;
        };
        self.options.remove(index);
        self.options[index.min(self.options.len() - 1)]
            .input
            .read(cx)
            .focus(window);
        self.input_changed(cx);
        cx.notify();
    }

    /// По Enter ведёт к следующему полю или отправляет форму из последнего.
    fn submit_option(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.options.iter().position(|option| option.id == id) else {
            return;
        };
        if let Some(next) = self.options.get(index + 1) {
            next.input.read(cx).focus(window);
        } else {
            self.submit(cx);
        }
    }

    /// Разрешает общему модальному слою проверять, можно ли закрыть форму.
    pub(super) fn is_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Применяет результат текущей попытки. При отказе оставляет все данные для повтора.
    pub(super) fn finish(
        &mut self,
        attempt: Uuid,
        result: Result<(), SendError>,
        cx: &mut Context<Self>,
    ) {
        if self.pending != Some(attempt) {
            return;
        }
        self.pending = None;
        if result.is_ok() {
            self.candidate = None;
            self.last_sent = None;
            self.invalid = false;
            for input in self.inputs() {
                input.update(cx, TextInput::clear);
            }
            cx.emit(PollDialogEvent::Close);
        } else {
            self.failed = true;
        }
        self.set_inputs_enabled(true, cx);
        cx.notify();
    }

    /// Обновляет снимок ввода и переиспользует его при возврате к уже отправленным значениям.
    fn input_changed(&mut self, cx: &mut Context<Self>) {
        if self.is_pending() {
            return;
        }
        let question = self.question.read(cx).text().trim();
        let options: Vec<_> = self
            .options
            .iter()
            .map(|option| option.input.read(cx).text().trim())
            .collect();
        let matches = |snapshot: &PreparedPoll| snapshot.matches_form(question, &options);
        if self.candidate.as_ref().is_some_and(matches) {
            return;
        }
        self.failed = false;
        let filled = !question.is_empty()
            && options.iter().filter(|value| !value.is_empty()).count() >= MIN_OPTIONS;
        self.candidate = self
            .last_sent
            .as_ref()
            .filter(|previous| matches(previous))
            .cloned()
            .or_else(|| {
                PreparedPoll::simple(
                    self.owner.clone(),
                    self.generation,
                    self.stream_id,
                    self.topic_id,
                    question,
                    &options,
                )
            });
        self.invalid = filled && self.candidate.is_none();
        cx.notify();
    }

    /// Временно блокирует редактирование уже отправленного ввода.
    fn set_inputs_enabled(&self, enabled: bool, cx: &mut Context<Self>) {
        for input in self.inputs() {
            input.update(cx, |input, cx| input.set_enabled(enabled, cx));
        }
    }

    /// Передаёт владельцу подготовленный опрос одной операцией.
    fn submit(&mut self, cx: &mut Context<Self>) {
        if !self.can_edit_options(cx) {
            return;
        }
        let Some(snapshot) = self.candidate.clone() else {
            return;
        };
        let attempt = Uuid::new_v4();
        self.last_sent = Some(snapshot.clone());
        self.pending = Some(attempt);
        self.failed = false;
        self.set_inputs_enabled(false, cx);
        cx.emit(PollDialogEvent::Submit { attempt, snapshot });
        cx.notify();
    }

    /// Запрашивает закрытие формы, если подтверждение ещё не ожидается.
    fn cancel(&self, cx: &mut Context<Self>) {
        if !self.is_pending() {
            cx.emit(PollDialogEvent::Close);
        }
    }
}

impl Render for PollDialog {
    /// Рисует форму внутри модального слоя и проводит фокус через её поля и кнопки.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.first_frame) {
            self.question.read(cx).focus(window);
            self.question_submit = Some(cx.subscribe_in(
                &self.question,
                window,
                |dialog, _, _: &TextInputSubmitted, window, cx| {
                    dialog.options[0].input.read(cx).focus(window);
                    cx.notify();
                },
            ));
        }
        for option in &mut self.options {
            if option.submit.is_none() {
                let id = option.id;
                option.submit = Some(cx.subscribe_in(
                    &option.input,
                    window,
                    move |dialog, _, _: &TextInputSubmitted, window, cx| {
                        dialog.submit_option(id, window, cx);
                        cx.notify();
                    },
                ));
            }
        }
        // Прокрутка отслеживает фокус поля и его кнопки удаления, включая переходы Tab.
        let focused_item = std::iter::once((0, self.question.read(cx).keyboard_focus()))
            .chain(self.options.iter().enumerate().flat_map(|(index, option)| {
                [
                    (index + 1, option.input.read(cx).keyboard_focus()),
                    (index + 1, option.remove_focus.clone()),
                ]
            }))
            .find(|(_, focus)| focus.is_focused(window));
        let next_focus = focused_item.as_ref().map(|(_, focus)| focus.clone());
        if self.last_scrolled != next_focus {
            self.last_scrolled = next_focus;
            if let Some((index, _)) = focused_item {
                self.scroll.scroll_to_item(index);
            }
        }
        let palette = Palette::for_window(window, cx);
        let language = Preferences::read_for(cx, &self.owner).language;
        let issue = if self.failed {
            Some((
                "desktop.messenger.poll.sendFailed",
                "composer-poll-send-failed",
            ))
        } else if self.invalid {
            Some((
                "desktop.messenger.poll.invalidForm",
                "composer-poll-invalid",
            ))
        } else {
            None
        };
        let pending = self.is_pending();
        let mut cancel = Button::new(
            "composer-poll-cancel",
            language.tr("desktop.messenger.poll.cancel"),
        );
        cancel.disabled = pending;
        let mut submit = Button::new(
            "composer-poll-submit",
            language.tr("desktop.messenger.poll.send"),
        );
        submit.appearance = ButtonAppearance::Primary;
        submit.disabled = pending || self.candidate.is_none();
        let dismiss = cx.entity().downgrade();
        let send = dismiss.clone();
        let edit = dismiss.clone();
        let remove = dismiss.clone();
        let mut add = Button::new(
            "composer-poll-add-option",
            language.tr("desktop.messenger.poll.addOption"),
        );
        add.disabled = pending || self.options.len() >= PreparedPoll::MAX_OPTIONS;
        div()
            .debug_selector(|| "composer-poll-dialog".into())
            .w((window.viewport_size().width - px(24.)).clamp(px(0.), px(420.)))
            .max_h((window.viewport_size().height - px(24.)).max(px(0.)))
            .p_4()
            .flex()
            .flex_col()
            .gap_3()
            .rounded(SURFACE_RADIUS)
            .border_1()
            .border_color(palette.border)
            .bg(palette.surface)
            .child(label(
                palette,
                TextRole::Heading,
                language.tr("desktop.messenger.poll.create"),
            ))
            .child(
                div()
                    .id("composer-poll-fields")
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(label(
                                palette,
                                TextRole::Label,
                                language.tr("desktop.messenger.poll.question"),
                            ))
                            .child(self.question.clone()),
                    )
                    .children(self.options.iter().enumerate().map(|(index, option)| {
                        let id = option.id;
                        let number = (index + 1).to_string();
                        let args = [("number", number.as_str())];
                        let remove_selector = format!("composer-poll-remove-option-{id}");
                        let mut button = Button::new(
                            SharedString::from(remove_selector.clone()),
                            language.tr_with("desktop.messenger.poll.removeOption", &args),
                        );
                        button.disabled = pending;
                        button.appearance = ButtonAppearance::Ghost;
                        let remove = remove.clone();
                        div()
                            .id(("composer-poll-row", id))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(label(
                                palette,
                                TextRole::Label,
                                language.tr_with("desktop.messenger.poll.option", &args),
                            ))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .when(id > MIN_OPTIONS, |field| {
                                                field.debug_selector(move || {
                                                    format!("composer-poll-option-{id}")
                                                })
                                            })
                                            .child(option.input.clone()),
                                    )
                                    .when(self.options.len() > MIN_OPTIONS, |row| {
                                        row.child(
                                            button
                                                .render(
                                                    palette,
                                                    Some(&option.remove_focus),
                                                    move |window, app| {
                                                        let _ = remove.update(app, |dialog, cx| {
                                                            dialog.remove_option(id, window, cx)
                                                        });
                                                    },
                                                )
                                                .debug_selector(move || remove_selector.clone()),
                                        )
                                    }),
                            )
                    })),
            )
            .child(
                div().flex_none().child(
                    add.render(palette, Some(&self.add_focus), move |window, app| {
                        let _ = edit.update(app, |dialog, cx| dialog.add_option(window, cx));
                    })
                    .debug_selector(|| "composer-poll-add-option".into()),
                ),
            )
            .children(issue.map(|(key, selector)| {
                label(palette, TextRole::Caption, language.tr(key))
                    .text_color(palette.danger)
                    .debug_selector(move || selector.into())
            }))
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        cancel
                            .render(palette, Some(&self.cancel_focus), move |_, app| {
                                let _ = dismiss.update(app, |dialog, cx| dialog.cancel(cx));
                            })
                            .debug_selector(|| "composer-poll-cancel".into()),
                    )
                    .child(
                        submit
                            .render(palette, Some(&self.send_focus), move |_, app| {
                                let _ = send.update(app, PollDialog::submit);
                            })
                            .debug_selector(|| "composer-poll-submit".into()),
                    ),
            )
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    //! Проверяет клавиатурный маршрут и прокрутку формы в небольшом окне.

    use gpui::{KeyUpEvent, Keystroke, TestAppContext, size};
    use workspace_core::context::AccountId;

    use super::*;
    use crate::gpui_client::{bind_keys, next_control, previous_control};

    /// Подключает к форме те же действия Tab, что и в рабочем окне.
    struct TestWindow(Entity<PollDialog>);

    impl Render for TestWindow {
        /// Размещает форму с общими обработчиками перехода фокуса.
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .on_action(next_control)
                .on_action(previous_control)
                .child(self.0.clone())
        }
    }

    /// Enter в поле перемещает фокус, а Enter на кнопке добавляет видимую строку.
    #[gpui::test]
    fn keyboard_scrolls_to_the_added_option(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let (root, ui) = cx.add_window_view(|_, cx| {
            let owner = OwnerContext {
                account_id: AccountId("poll-form-test".into()),
                server: "https://example.test".into(),
                organization_id: "org".into(),
                project_id: "project".into(),
                user_id: "user".into(),
            };
            TestWindow(cx.new(|cx| {
                PollDialog::new(Uuid::nil(), Uuid::nil(), owner, SessionGeneration(1), cx)
            }))
        });
        ui.simulate_resize(size(px(400.), px(250.)));
        ui.run_until_parked();
        ui.simulate_keystrokes("enter tab tab");
        ui.simulate_event(KeyUpEvent {
            keystroke: Keystroke::parse("enter").unwrap(),
        });
        ui.run_until_parked();
        ui.update(|window, app| {
            // Новый вариант внизу, так что поле доступно вводу только при прокрутке.
            let dialog = root.read(app).0.read(app);
            assert_eq!(dialog.options.len(), 3);
            assert!(dialog.options[2].input.read(app).is_focused(window));
            assert!(dialog.scroll.offset().y < px(0.));
        });
        ui.simulate_keystrokes("shift-tab shift-tab shift-tab shift-tab shift-tab");
        ui.run_until_parked();
        ui.update(|window, app| {
            let dialog = root.read(app).0.read(app);
            assert!(dialog.question.read(app).is_focused(window));
            assert_eq!(dialog.scroll.offset().y, px(0.));
        });
    }
}

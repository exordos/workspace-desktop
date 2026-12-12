//! Собирает модальную форму простого опроса и хранит подготовленный снимок для повтора.
//! Владелец диалога отправляет снимок и возвращает исход операции.

use gpui::{
    Context, Entity, EventEmitter, FocusHandle, Render, Subscription, Window, div, prelude::*, px,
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

const FIELDS: [(&str, &str); 3] = [
    ("composer-poll-question", "desktop.messenger.poll.question"),
    (
        "composer-poll-option-one",
        "desktop.messenger.poll.optionOne",
    ),
    (
        "composer-poll-option-two",
        "desktop.messenger.poll.optionTwo",
    ),
];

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
    inputs: [Entity<TextInput>; 3], // Вопрос и два обязательных варианта.
    candidate: Option<PreparedPoll>, // Подготовленный снимок текущего допустимого ввода.
    last_sent: Option<PreparedPoll>, // Снимок прежней попытки, который можно отправить повторно.
    pending: Option<Uuid>, // Действующая попытка, пока ожидается результат.
    failed: bool,        // Показывает ошибку последней завершённой отправки.
    invalid: bool,       // Все поля заполнены, но их значения не образуют допустимый опрос.
    cancel_focus: FocusHandle, // Стабильная позиция кнопки отмены в порядке Tab.
    send_focus: FocusHandle, // Стабильная позиция отправки в порядке Tab.
    first_frame: bool,   // Ставит первый фокус после открытия модального окна.
    _changes: [Subscription; 3], // Пересчитывают допустимость и снимок при вводе.
    _submit: Option<Subscription>, // Передаёт Enter из последнего поля в отправку формы.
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
        let inputs = FIELDS.map(|(id, _)| cx.new(|cx| TextInput::new(id, "", false, cx)));
        let changes = inputs.each_ref().map(|input| {
            cx.subscribe(input, |dialog, _, _: &TextInputChanged, cx| {
                dialog.input_changed(cx)
            })
        });
        Self {
            owner,
            generation,
            stream_id,
            topic_id,
            inputs,
            candidate: None,
            last_sent: None,
            pending: None,
            failed: false,
            invalid: false,
            cancel_focus: cx.focus_handle().tab_stop(true),
            send_focus: cx.focus_handle().tab_stop(true),
            first_frame: true,
            _changes: changes,
            _submit: None,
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
            for input in &self.inputs {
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
        let [question, first, second] = self
            .inputs
            .each_ref()
            .map(|input| input.read(cx).text().trim());
        let matches = |snapshot: &PreparedPoll| snapshot.matches_form(question, first, second);
        if self.candidate.as_ref().is_some_and(matches) {
            return;
        }
        self.failed = false;
        let filled = [question, first, second]
            .iter()
            .all(|value| !value.is_empty());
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
                    first,
                    second,
                )
            });
        self.invalid = filled && self.candidate.is_none();
        cx.notify();
    }

    /// Временно блокирует редактирование уже отправленного ввода.
    fn set_inputs_enabled(&self, enabled: bool, cx: &mut Context<Self>) {
        for input in &self.inputs {
            input.update(cx, |input, cx| input.set_enabled(enabled, cx));
        }
    }

    /// Передаёт владельцу подготовленный опрос одной операцией.
    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.is_pending()
            || self
                .inputs
                .iter()
                .any(|input| input.read(cx).is_composing())
        {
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
            self.inputs[0].read(cx).focus(window);
            self._submit = Some(cx.subscribe_in(
                &self.inputs[2],
                window,
                |dialog, _, _: &TextInputSubmitted, _, cx| {
                    dialog.submit(cx);
                },
            ));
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
        div()
            .debug_selector(|| "composer-poll-dialog".into())
            .w((window.viewport_size().width - px(24.)).clamp(px(0.), px(420.)))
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
            .children(self.inputs.iter().zip(FIELDS).map(|(input, (_, key))| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(label(palette, TextRole::Label, language.tr(key)))
                    .child(input.clone())
            }))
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

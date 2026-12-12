//! Показывает подключения CalDAV в боковой панели календаря.
//! Хранит поля формы в памяти и передаёт пароль владельцу одним событием.

use std::cell::RefCell;

use gpui::{Context, Div, Entity, FocusHandle, Stateful, Subscription, div, prelude::*, px};
use uuid::Uuid;

use crate::gpui_client::{
    Language,
    ui::{
        Button, ButtonAppearance, Palette, TextInput, TextInputChanged, TextInputSubmitted,
        TextRole, label,
    },
};

use super::{CalendarView, LoadState};

/// Действие пользователя в панели подключений.
pub(in crate::gpui_client) enum CalendarCaldavIntent {
    Open,                                               // Загрузить подключения при открытии панели.
    Refresh, // Перечитать подключения, каталог календарей и текущий период.
    Create(RefCell<Option<CalendarCaldavCredentials>>), // Владелец забирает данные один раз.
}

/// Введённые настройки для передачи в команду подключения.
pub(in crate::gpui_client) struct CalendarCaldavCredentials {
    pub url: String,      // HTTPS-адрес сервера CalDAV.
    pub username: String, // Логин на сервере CalDAV.
    pub password: String, // Скрытый пароль только для текущего запроса.
}

/// Безопасный снимок панели для действующего входа.
#[derive(Clone, Default)]
pub(in crate::gpui_client) struct CalendarCaldavState {
    pub connections: Vec<CalendarCaldavConnection>, // Последние полученные записи.
    pub load: Option<LoadState>,                    // Загрузка подключений, None до первого чтения.
    pub creating: bool, // Ожидается результат запроса создания или его сверки.
    pub create_error: Option<CalendarCaldavError>, // Причина последней ошибки создания.
}

/// Данные подключения, которые можно вывести пользователю.
#[derive(Clone)]
pub(in crate::gpui_client) struct CalendarCaldavConnection {
    pub id: Uuid,                     // Идентификатор записи сервера без настроек доступа.
    pub status: CalendarCaldavStatus, // Состояние, сообщённое сервером.
}

/// Понятные экрану состояния синхронизации.
#[derive(Clone, Copy)]
pub(in crate::gpui_client) enum CalendarCaldavStatus {
    New,      // Сервер ещё не завершил первый импорт.
    Syncing,  // Сервер выполняет синхронизацию.
    Active,   // Сервер подтвердил доступность подключения.
    Error,    // Сервер сообщил об ошибке синхронизации.
    Disabled, // Подключение отключено.
    Unknown,  // Этому состоянию сервера пока нет отдельной подписи.
}

impl CalendarCaldavStatus {
    /// Возвращает ключ подписи состояния.
    fn key(self) -> &'static str {
        match self {
            Self::New => "calendar.caldav.status.new",
            Self::Syncing => "calendar.caldav.status.syncing",
            Self::Active => "calendar.caldav.status.active",
            Self::Error => "calendar.caldav.status.error",
            Self::Disabled => "calendar.caldav.status.disabled",
            Self::Unknown => "calendar.caldav.status.unknown",
        }
    }
}

/// Ошибка создания без ответа сервера и настроек подключения.
#[derive(Clone, Copy)]
pub(in crate::gpui_client) enum CalendarCaldavError {
    Forbidden,  // Запрещено создавать подключения.
    Validation, // Сервер или Core отклонил введённые данные.
    Unknown,    // Создание не удалось подтвердить, доступен повтор той же попытки.
    Failed,     // Сервер достоверно отказал в создании.
}

impl CalendarCaldavError {
    /// Возвращает ключ безопасного сообщения об ошибке.
    fn key(self) -> &'static str {
        match self {
            Self::Forbidden => "calendar.caldav.forbidden",
            Self::Validation => "calendar.caldav.validation",
            Self::Unknown => "calendar.caldav.unknown",
            Self::Failed => "calendar.caldav.failed",
        }
    }
}

const FIELDS: [(&str, &str, bool); 3] = [
    ("calendar-caldav-url", "calendar.caldav.url", false),
    (
        "calendar-caldav-username",
        "calendar.caldav.username",
        false,
    ),
    ("calendar-caldav-password", "calendar.caldav.password", true),
];

/// Локальные поля и клавиатурный фокус панели бокового меню.
pub(super) struct CaldavPanel {
    open: bool,                     // Пользователь переключил боковую панель на подключения.
    state: CalendarCaldavState,     // Снимок от владельца календаря.
    inputs: [Entity<TextInput>; 3], // Адрес, логин и скрытый пароль в порядке Tab.
    entry_focus: FocusHandle,       // Фокус кнопки открытия и закрытия.
    submit_focus: FocusHandle,      // Фокус кнопки отправки.
    refresh_focus: FocusHandle,     // Фокус кнопки обновления.
    _changes: [Subscription; 3],    // Обновляют доступность кнопки после ввода.
    _submit: Subscription,          // Переводит Enter в поле пароля в отправку формы.
}

impl CaldavPanel {
    /// Готовит общие поля формы и обработчики изменения значения.
    pub(super) fn new(language: Language, cx: &mut Context<CalendarView>) -> Self {
        let inputs = FIELDS.map(|(id, _, masked)| cx.new(|cx| TextInput::new(id, "", masked, cx)));
        inputs[0].update(cx, |input, cx| {
            input.set_placeholder(language.tr("calendar.caldav.url_hint"), cx);
        });
        let changes = inputs
            .each_ref()
            .map(|input| cx.subscribe(input, |_, _, _: &TextInputChanged, cx| cx.notify()));
        let submit = cx.subscribe(&inputs[2], |view, _, _: &TextInputSubmitted, cx| {
            view.caldav.submit(cx);
        });
        Self {
            open: false,
            state: CalendarCaldavState::default(),
            inputs,
            entry_focus: cx.focus_handle().tab_stop(true),
            submit_focus: cx.focus_handle().tab_stop(true),
            refresh_focus: cx.focus_handle().tab_stop(true),
            _changes: changes,
            _submit: submit,
        }
    }

    /// Обновляет подсказку поля для языка текущего аккаунта.
    pub(super) fn set_language(&self, language: Language, cx: &mut Context<CalendarView>) {
        self.inputs[0].update(cx, |input, cx| {
            input.set_placeholder(language.tr("calendar.caldav.url_hint"), cx);
        });
    }

    /// Применяет статус запросов и обновляет доступность полей.
    pub(super) fn set_state(&mut self, state: CalendarCaldavState, cx: &mut Context<CalendarView>) {
        let succeeded = self.state.creating && !state.creating && state.create_error.is_none();
        if succeeded {
            self.clear_inputs(cx);
        }
        let enabled = !state.creating;
        self.state = state;
        for input in &self.inputs {
            input.update(cx, |input, cx| input.set_enabled(enabled, cx));
        }
        cx.notify();
    }

    /// Сбрасывает состояние и поля при выходе из раздела или смене аккаунта.
    pub(super) fn reset(&mut self, cx: &mut Context<CalendarView>) {
        self.close(cx);
        self.set_state(CalendarCaldavState::default(), cx);
    }

    /// Показывает, открыты ли подключения в боковой панели.
    pub(super) fn is_open(&self) -> bool {
        self.open
    }

    /// Закрывает форму и очищает ввод, включая пароль.
    fn close(&mut self, cx: &mut Context<CalendarView>) {
        self.open = false;
        self.clear_inputs(cx);
        cx.notify();
    }

    /// Даёт тесту проверить очистку, не читая значение пароля.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn password_is_empty(&self, cx: &gpui::App) -> bool {
        self.inputs[2].read(cx).text().is_empty()
    }

    /// Убирает значения полей вместе с выделением и незавершённым вводом.
    fn clear_inputs(&self, cx: &mut Context<CalendarView>) {
        for input in &self.inputs {
            input.update(cx, TextInput::clear);
        }
    }

    /// Разрешает отправку после заполнения полей и завершения предыдущего запроса.
    fn can_submit(&self, cx: &Context<CalendarView>) -> bool {
        self.open
            && !self.state.creating
            && !self.inputs[0].read(cx).text().trim().is_empty()
            && !self.inputs[1].read(cx).text().trim().is_empty()
            && !self.inputs[2].read(cx).text().is_empty()
    }

    /// Очищает пароль до отправки и закрывает возможность двойного запуска.
    fn submit(&mut self, cx: &mut Context<CalendarView>) {
        if !self.can_submit(cx) {
            return;
        }
        let credentials = CalendarCaldavCredentials {
            url: self.inputs[0].read(cx).text().trim().to_owned(),
            username: self.inputs[1].read(cx).text().trim().to_owned(),
            password: self.inputs[2].read(cx).text().to_owned(),
        };
        self.inputs[2].update(cx, TextInput::clear);
        self.set_state(
            CalendarCaldavState {
                creating: true,
                create_error: None,
                ..self.state.clone()
            },
            cx,
        );
        cx.emit(CalendarCaldavIntent::Create(RefCell::new(Some(
            credentials,
        ))));
    }

    /// Рисует вход в панель и возвращает фокус к нему после закрытия.
    pub(super) fn entry(
        &self,
        language: Language,
        palette: Palette,
        cx: &Context<CalendarView>,
    ) -> Stateful<Div> {
        let (id, caption) = if self.open {
            ("calendar-caldav-close", "calendar.close")
        } else {
            ("calendar-caldav-open", "calendar.caldav.title")
        };
        let entity = cx.entity();
        Button::new(id, language.tr(caption))
            .render(palette, Some(&self.entry_focus), move |window, app| {
                entity.update(app, |view, cx| {
                    let panel = &mut view.caldav;
                    if panel.open {
                        panel.close(cx);
                        window.focus(&panel.entry_focus);
                    } else {
                        panel.open = true;
                        panel.inputs[0].read(cx).focus(window);
                        cx.emit(CalendarCaldavIntent::Open);
                        cx.notify();
                    }
                });
            })
            .debug_selector(move || id.into())
            .flex_shrink_0()
            .w_full()
    }

    /// Рисует форму, отдельно показывает ошибки и состояния подключений.
    pub(super) fn render(
        &self,
        language: Language,
        palette: Palette,
        cx: &Context<CalendarView>,
    ) -> Stateful<Div> {
        let entity = cx.entity();
        let submit_entity = entity.clone();
        let mut submit = Button::new(
            "calendar-caldav-submit",
            language.tr("calendar.caldav.connect"),
        );
        submit.appearance = ButtonAppearance::Primary;
        submit.disabled = !self.can_submit(cx);
        let mut refresh = Button::new(
            "calendar-caldav-refresh",
            language.tr("calendar.caldav.refresh"),
        );
        refresh.disabled =
            self.state.creating || matches!(self.state.load, Some(LoadState::Loading));
        let load_message = match &self.state.load {
            Some(LoadState::Loading) | None => Some(language.tr("calendar.caldav.loading")),
            Some(LoadState::Error(message)) => Some(message.as_str()),
            Some(LoadState::Ready) if self.state.connections.is_empty() => {
                Some(language.tr("calendar.caldav.empty"))
            }
            Some(LoadState::Ready) => None,
        };
        div()
            .id("calendar-caldav-panel")
            .debug_selector(|| "calendar-caldav-panel".into())
            .w_full()
            .flex()
            .flex_col()
            .flex_shrink_0()
            .gap_3()
            .child(label(
                palette,
                TextRole::Heading,
                language.tr("calendar.caldav.title"),
            ))
            .children(self.inputs.iter().zip(FIELDS).map(|(input, (_, key, _))| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(label(palette, TextRole::Label, language.tr(key)))
                    .child(input.clone())
            }))
            .children(self.state.creating.then(|| {
                label(
                    palette,
                    TextRole::Caption,
                    language.tr("calendar.caldav.creating"),
                )
                .debug_selector(|| "calendar-caldav-creating".into())
            }))
            .children(self.state.create_error.map(|error| {
                let selector = match error {
                    CalendarCaldavError::Forbidden => "calendar-caldav-forbidden",
                    CalendarCaldavError::Unknown => "calendar-caldav-unknown",
                    _ => "calendar-caldav-create-error",
                };
                label(palette, TextRole::Caption, language.tr(error.key()))
                    .text_color(palette.danger)
                    .debug_selector(move || selector.into())
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        submit
                            .render(palette, Some(&self.submit_focus), move |_, app| {
                                submit_entity.update(app, |view, cx| view.caldav.submit(cx));
                            })
                            .debug_selector(|| "calendar-caldav-submit".into()),
                    )
                    .child(
                        refresh
                            .render(palette, Some(&self.refresh_focus), move |_, app| {
                                entity.update(app, |_, cx| cx.emit(CalendarCaldavIntent::Refresh));
                            })
                            .debug_selector(|| "calendar-caldav-refresh".into()),
                    ),
            )
            .children(load_message.map(|message| {
                label(palette, TextRole::Caption, message.to_owned())
                    .when(
                        matches!(self.state.load, Some(LoadState::Error(_))),
                        |label| label.text_color(palette.danger),
                    )
                    .debug_selector(|| "calendar-caldav-load-message".into())
            }))
            .children(self.state.connections.iter().map(|connection| {
                let id = connection.id;
                div()
                    .id(gpui::ElementId::Uuid(id))
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .py(px(8.))
                    .border_t_1()
                    .border_color(palette.border)
                    .child(label(palette, TextRole::Caption, id.to_string()))
                    .child(
                        label(
                            palette,
                            TextRole::Body,
                            language.tr(connection.status.key()),
                        )
                        .debug_selector(move || format!("calendar-caldav-status-{id}")),
                    )
            }))
    }
}

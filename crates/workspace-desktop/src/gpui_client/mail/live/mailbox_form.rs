//! Показывает подключение ящика, смену пароля и подтверждение отключения.
//! Хранит поля и фокус, проверяет ввод и передаёт действия экрану почты.

use gpui::{
    Context, Div, Entity, EntityId, EventEmitter, FocusHandle, IntoElement, KeyDownEvent, Render,
    Stateful, Subscription, Window, div, prelude::*, px,
};
use workspace_core::mail::{MailboxEndpoint, MailboxTls};

use crate::gpui_client::{
    i18n::Language,
    ui::{
        Button, ButtonAppearance, Palette, TextInput, TextInputChanged, TextInputSubmitted,
        TextRole, dialog_card, label,
    },
};

#[cfg(all(test, feature = "gpui-test"))]
mod tests;

/// Определяет поля и основное действие открытой формы.
pub(in crate::gpui_client::mail::live) enum MailboxFormMode {
    Connect, // Ввод адреса, пароля и параметров серверов нового ящика.
    Password {
        address: String, // Адрес ящика, у которого меняется пароль.
        reconnect: bool, // Отключённый ящик после смены пароля возобновит работу.
    },
    Disable {
        address: String, // Адрес ящика, синхронизацию которого останавливаем.
    },
}

/// Значения, которые экран дополняет UUID попытки подключения.
#[derive(Clone)]
pub(in crate::gpui_client::mail::live) struct MailboxFormFields {
    pub email: String,            // Адрес нового ящика.
    pub username: Option<String>, // Если пусто, Core использует адрес как логин.
    pub password: String,         // Пароль почты или приложения, без изменений.
    pub imap: MailboxEndpoint,    // Сервер входящей почты.
    pub smtp: MailboxEndpoint,    // Сервер исходящей почты.
}

/// Передаёт действие экрану, который владеет командой и её результатом.
pub(in crate::gpui_client::mail::live) enum MailboxFormEvent {
    Connect(MailboxFormFields), // Создать ящик или повторить ту же попытку.
    UpdatePassword(String),     // Заменить пароль выбранного ящика.
    Disable,                    // Подтвердить остановку синхронизации.
    CheckStatus,                // Сверить исход предыдущего запроса без пароля.
    Cancel,                     // Закрыть форму.
}

/// Описывает состояние запроса и переданный экраном ключ сообщения.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(in crate::gpui_client::mail::live) enum MailboxFormState {
    Editing,                   // Поля доступны для ввода.
    Pending,                   // Запрос идёт, повторное действие заблокировано.
    Failed(&'static str),      // Ключ ошибки подтверждённого отказа.
    Unconfirmed(&'static str), // Ключ сообщения о неизвестном результате записи.
}

/// Поля одного почтового протокола и текущее шифрование.
struct EndpointInput {
    host: Entity<TextInput>,     // Имя почтового сервера.
    port: Entity<TextInput>,     // Номер порта в десятичной записи.
    tls: MailboxTls,             // Выбранный способ шифрования.
    tls_focus: [FocusHandle; 2], // Фокус обычного TLS и STARTTLS в этом порядке.
}

impl EndpointInput {
    /// Создаёт пару полей и предлагает обычный порт для выбранного шифрования.
    fn new(
        host_id: &'static str,
        port_id: &'static str,
        default_port: &str,
        tls: MailboxTls,
        cx: &mut Context<MailboxForm>,
    ) -> Self {
        Self {
            host: cx.new(|cx| TextInput::new(host_id, "", false, cx)),
            port: cx.new(|cx| {
                let mut field = TextInput::new(port_id, "", false, cx);
                field.set_text(default_port, cx);
                field
            }),
            tls,
            tls_focus: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
        }
    }
}

/// Модальный слой почты, доступный через мышь и клавиатуру.
pub(in crate::gpui_client::mail::live) struct MailboxForm {
    mode: MailboxFormMode,             // Действие, ради которого открыта форма.
    state: MailboxFormState,           // Последнее состояние записи или сверки.
    language: Language,                // Язык выбранного аккаунта.
    email: Entity<TextInput>,          // Адрес создаваемого ящика.
    username: Entity<TextInput>,       // Необязательный логин создаваемого ящика.
    password: Entity<TextInput>,       // Маскированное поле для подключения или смены пароля.
    imap: EndpointInput,               // Поля входящего сервера.
    smtp: EndpointInput,               // Поля исходящего сервера.
    region: FocusHandle,               // Граница обхода клавиатурой, пока форма открыта.
    region_end: FocusHandle,           // Точка для обратного обхода с конца формы.
    submit_focus: FocusHandle,         // Основное действие диалога.
    check_focus: FocusHandle,          // Отдельная сверка при неизвестном результате.
    cancel_focus: FocusHandle,         // Безопасное действие закрытия.
    return_focus: Option<FocusHandle>, // Контрол, из которого открыли форму, если известен.
    next_focus: Option<FocusHandle>,   // Цель фокуса на следующем кадре.
    invalid: Option<(EntityId, &'static str)>, // Поле с ошибкой и ключ его сообщения.
    _input_subscriptions: Vec<Subscription>, // Связывает Enter и изменение полей с формой.
}

impl EventEmitter<MailboxFormEvent> for MailboxForm {}

impl MailboxForm {
    /// Готовит одну форму. При первом кадре её фокус получает подходящее поле или отмена.
    pub(in crate::gpui_client::mail::live) fn new(
        mode: MailboxFormMode,
        language: Language,
        return_focus: Option<FocusHandle>,
        cx: &mut Context<Self>,
    ) -> Self {
        let email = cx.new(|cx| TextInput::new("mail-mailbox-email", "", false, cx));
        let username = cx.new(|cx| TextInput::new("mail-mailbox-username", "", false, cx));
        let password = cx.new(|cx| TextInput::new("mail-mailbox-password", "", true, cx));
        let imap = EndpointInput::new(
            "mail-mailbox-imap-host",
            "mail-mailbox-imap-port",
            "993",
            MailboxTls::Implicit,
            cx,
        );
        let smtp = EndpointInput::new(
            "mail-mailbox-smtp-host",
            "mail-mailbox-smtp-port",
            "587",
            MailboxTls::StartTls,
            cx,
        );
        let cancel_focus = cx.focus_handle().tab_stop(true);
        let next_focus = match &mode {
            MailboxFormMode::Connect => email.read(cx).keyboard_focus(),
            MailboxFormMode::Password { .. } => password.read(cx).keyboard_focus(),
            MailboxFormMode::Disable { .. } => cancel_focus.clone(),
        };
        let mut input_subscriptions = Vec::new();
        for field in [
            &email, &username, &password, &imap.host, &imap.port, &smtp.host, &smtp.port,
        ] {
            input_subscriptions.push(cx.subscribe(
                field,
                |form, input, _: &TextInputChanged, cx| {
                    if form.invalid.is_some_and(|(id, _)| id == input.entity_id()) {
                        form.invalid = None;
                        input.update(cx, |input, cx| input.set_invalid(false, cx));
                        cx.notify();
                    }
                },
            ));
            input_subscriptions.push(cx.subscribe(field, |form, _, _: &TextInputSubmitted, cx| {
                if !matches!(form.state, MailboxFormState::Unconfirmed(_)) {
                    form.submit(cx);
                }
            }));
        }
        Self {
            mode,
            state: MailboxFormState::Editing,
            language,
            email,
            username,
            password,
            imap,
            smtp,
            region: cx.focus_handle(),
            region_end: cx.focus_handle(),
            submit_focus: cx.focus_handle().tab_stop(true),
            check_focus: cx.focus_handle().tab_stop(true),
            cancel_focus,
            return_focus,
            next_focus: Some(next_focus),
            invalid: None,
            _input_subscriptions: input_subscriptions,
        }
    }

    /// Перерисовывает подписи после смены языка, сохраняя поля формы.
    pub(in crate::gpui_client::mail::live) fn set_language(
        &mut self,
        language: Language,
        cx: &mut Context<Self>,
    ) {
        if self.language != language {
            self.language = language;
            cx.notify();
        }
    }

    /// Принимает состояние запроса от экрана и обновляет доступные действия.
    pub(in crate::gpui_client::mail::live) fn set_state(
        &mut self,
        state: MailboxFormState,
        cx: &mut Context<Self>,
    ) {
        if self.state == state {
            return;
        }
        self.state = state;
        let can_edit = self.can_edit_details();
        for field in [
            &self.email,
            &self.username,
            &self.imap.host,
            &self.imap.port,
            &self.smtp.host,
            &self.smtp.port,
        ] {
            field.update(cx, |field, cx| field.set_enabled(can_edit, cx));
        }
        self.password.update(cx, |field, cx| {
            field.set_enabled(state != MailboxFormState::Pending, cx)
        });
        self.next_focus = Some(match state {
            MailboxFormState::Pending => self.region.clone(),
            MailboxFormState::Unconfirmed(_) => self.check_focus.clone(),
            _ if matches!(&self.mode, MailboxFormMode::Disable { .. }) => self.cancel_focus.clone(),
            _ => self.password.read(cx).keyboard_focus(),
        });
        cx.notify();
    }

    /// Очищает пароль и возвращает фокус в точку входа, если форма ещё владеет фокусом.
    pub(in crate::gpui_client::mail::live) fn close(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.clear_secret(cx);
        self.next_focus = None;
        if let Some(focus) = self.return_focus.take()
            && self.region.contains_focused(window, cx)
        {
            window.focus(&focus);
        }
    }

    /// Убирает пароль из формы при отправке запроса, закрытии или смене страницы.
    pub(in crate::gpui_client::mail::live) fn clear_secret(&self, cx: &mut Context<Self>) {
        self.password.update(cx, |field, cx| field.clear(cx));
    }

    /// Защищает параметры уже начатой попытки, разрешая повтор с новым вводом пароля.
    fn can_edit_details(&self) -> bool {
        matches!(
            self.state,
            MailboxFormState::Editing | MailboxFormState::Failed(_)
        )
    }

    /// Возвращает сервер и порт, помечая первое незаполненное поле.
    fn read_endpoint(&mut self, incoming: bool, cx: &mut Context<Self>) -> Option<MailboxEndpoint> {
        let endpoint = if incoming { &self.imap } else { &self.smtp };
        let host = endpoint.host.read(cx).text().trim();
        if host.is_empty() {
            self.invalidate(endpoint.host.clone(), "mail.mailboxForm.hostRequired", cx);
            return None;
        }
        let Some(port) = endpoint
            .port
            .read(cx)
            .text()
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|port| *port > 0)
        else {
            self.invalidate(endpoint.port.clone(), "mail.mailboxForm.portInvalid", cx);
            return None;
        };
        Some(MailboxEndpoint {
            host: host.to_owned(),
            port,
            tls: endpoint.tls,
        })
    }

    /// Выделяет неверное поле и переводит фокус к нему.
    fn invalidate(&mut self, field: Entity<TextInput>, key: &'static str, cx: &mut Context<Self>) {
        self.clear_invalid(cx);
        field.update(cx, |field, cx| field.set_invalid(true, cx));
        self.invalid = Some((field.entity_id(), key));
        self.next_focus = Some(field.read(cx).keyboard_focus());
        cx.notify();
    }

    /// Убирает локальную ошибку поля перед следующим действием.
    fn clear_invalid(&mut self, cx: &mut Context<Self>) {
        let Some((id, _)) = self.invalid.take() else {
            return;
        };
        if let Some(input) = [
            &self.email,
            &self.password,
            &self.imap.host,
            &self.imap.port,
            &self.smtp.host,
            &self.smtp.port,
        ]
        .into_iter()
        .find(|input| input.entity_id() == id)
        {
            input.update(cx, |input, cx| input.set_invalid(false, cx));
        }
    }

    /// Формирует намерение пользователя из проверенных значений, не обращаясь к серверу.
    fn submit(&mut self, cx: &mut Context<Self>) {
        if self.state == MailboxFormState::Pending {
            return;
        }
        let event = match &self.mode {
            MailboxFormMode::Connect => {
                let email = self.email.read(cx).text().trim().to_owned();
                if !email.split_once('@').is_some_and(|(local, domain)| {
                    !local.is_empty() && !domain.is_empty() && !domain.contains('@')
                }) || email.contains(char::is_whitespace)
                {
                    self.invalidate(self.email.clone(), "mail.mailboxForm.emailInvalid", cx);
                    return;
                }
                let Some(imap) = self.read_endpoint(true, cx) else {
                    return;
                };
                let Some(smtp) = self.read_endpoint(false, cx) else {
                    return;
                };
                let Some(password) = self.read_password(cx) else {
                    return;
                };
                let username = self.username.read(cx).text().trim();
                MailboxFormEvent::Connect(MailboxFormFields {
                    email,
                    username: (!username.is_empty()).then(|| username.to_owned()),
                    password,
                    imap,
                    smtp,
                })
            }
            MailboxFormMode::Password { .. } => {
                let Some(password) = self.read_password(cx) else {
                    return;
                };
                MailboxFormEvent::UpdatePassword(password)
            }
            MailboxFormMode::Disable { .. } => MailboxFormEvent::Disable,
        };
        self.begin(event, cx);
    }

    /// Читает пароль без обрезания значимых пробелов.
    fn read_password(&mut self, cx: &mut Context<Self>) -> Option<String> {
        let password = self.password.read(cx).text();
        if password.is_empty() {
            self.invalidate(
                self.password.clone(),
                "mail.mailboxForm.passwordRequired",
                cx,
            );
            return None;
        }
        Some(password.to_owned())
    }

    /// Блокирует форму до результата сразу, включая повторные клавиши и клики.
    fn begin(&mut self, event: MailboxFormEvent, cx: &mut Context<Self>) {
        self.clear_invalid(cx);
        self.clear_secret(cx);
        self.set_state(MailboxFormState::Pending, cx);
        cx.emit(event);
    }

    /// Просит перечитать серверное состояние без повторной записи.
    fn check(&mut self, cx: &mut Context<Self>) {
        if matches!(self.state, MailboxFormState::Unconfirmed(_)) {
            self.begin(MailboxFormEvent::CheckStatus, cx);
        }
    }

    /// Закрывает форму по явной отмене, пока запрос не выполняется.
    fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.state != MailboxFormState::Pending {
            self.close(window, cx);
            cx.emit(MailboxFormEvent::Cancel);
        }
    }

    /// Не выпускает Tab за пределы формы и принимает Escape для отмены.
    fn handle_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" if !modifiers.shift => self.cancel(window, cx),
            "tab" if self.state == MailboxFormState::Pending => window.focus(&self.region),
            "tab" => {
                // С торца диалога продолжаем обход от противоположного торца.
                if modifiers.shift {
                    window.focus_prev();
                    if !self.region.contains_focused(window, cx) {
                        window.focus(&self.region_end);
                        window.focus_prev();
                    }
                } else {
                    window.focus_next();
                    if !self.region.contains_focused(window, cx) {
                        window.focus(&self.region);
                        window.focus_next();
                    }
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Рисует параметры одного сервера с двумя явными режимами шифрования.
    fn endpoint(&self, incoming: bool, palette: Palette, cx: &Context<Self>) -> Div {
        let endpoint = if incoming { &self.imap } else { &self.smtp };
        let title = if incoming {
            "mail.mailboxForm.imap"
        } else {
            "mail.mailboxForm.smtp"
        };
        let mut modes = div().flex().flex_wrap().gap(px(6.));
        for (index, (tls, name)) in [
            (MailboxTls::Implicit, "mail.mailboxForm.implicit"),
            (MailboxTls::StartTls, "mail.mailboxForm.startTls"),
        ]
        .into_iter()
        .enumerate()
        {
            let id = match (incoming, index) {
                (true, 0) => "mail-mailbox-imap-tls",
                (true, _) => "mail-mailbox-imap-starttls",
                (false, 0) => "mail-mailbox-smtp-tls",
                (false, _) => "mail-mailbox-smtp-starttls",
            };
            let mut button = Button::new(id, self.language.tr(name));
            button.appearance = if endpoint.tls == tls {
                ButtonAppearance::Primary
            } else {
                ButtonAppearance::Neutral
            };
            button.disabled = !self.can_edit_details();
            let view = cx.weak_entity();
            modes = modes.child(
                button
                    .render(palette, Some(&endpoint.tls_focus[index]), move |_, app| {
                        let _ = view.update(app, |form, cx| {
                            let endpoint = if incoming {
                                &mut form.imap
                            } else {
                                &mut form.smtp
                            };
                            endpoint.tls = tls;
                            cx.notify();
                        });
                    })
                    .debug_selector(move || id.into()),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(6.))
                    .child(label(palette, TextRole::Label, self.language.tr(title)))
                    .child(modes),
            )
            .child(
                div()
                    .flex()
                    .items_end()
                    .gap(px(8.))
                    .child(
                        self.field(&endpoint.host, "mail.mailboxForm.host", palette)
                            .flex_1(),
                    )
                    .child(
                        self.field(&endpoint.port, "mail.mailboxForm.port", palette)
                            .w(px(76.))
                            .flex_none(),
                    ),
            )
    }

    /// Показывает видимую подпись над общим полем ввода.
    fn field(&self, input: &Entity<TextInput>, key: &'static str, palette: Palette) -> Div {
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(label(palette, TextRole::Caption, self.language.tr(key)))
            .child(input.clone())
    }

    /// Подготавливает поля, подпись диалога и подпись подтверждения для текущего режима.
    fn content(&self, palette: Palette, cx: &Context<Self>) -> (&'static str, &'static str, Div) {
        let body = div().flex().flex_col().gap(px(10.));
        match &self.mode {
            MailboxFormMode::Connect => (
                "mail.mailboxForm.connectTitle",
                "mail.mailboxForm.connect",
                body.child(self.field(&self.email, "mail.mailboxForm.email", palette))
                    .child(self.field(&self.username, "mail.mailboxForm.username", palette))
                    .child(self.field(&self.password, "mail.mailboxForm.password", palette))
                    .child(self.endpoint(true, palette, cx))
                    .child(self.endpoint(false, palette, cx)),
            ),
            MailboxFormMode::Password { address, reconnect } => (
                if *reconnect {
                    "mail.mailboxForm.reconnectTitle"
                } else {
                    "mail.mailboxForm.passwordTitle"
                },
                if *reconnect {
                    "mail.mailboxForm.reconnect"
                } else {
                    "mail.mailboxForm.savePassword"
                },
                body.child(label(palette, TextRole::Body, address.clone()).truncate())
                    .child(self.field(&self.password, "mail.mailboxForm.newPassword", palette)),
            ),
            MailboxFormMode::Disable { address } => (
                "mail.mailboxForm.disableTitle",
                "mail.mailboxForm.disable",
                body.child(label(palette, TextRole::Body, address.clone()).truncate())
                    .child(label(
                        palette,
                        TextRole::Body,
                        self.language.tr("mail.mailboxForm.disableExplanation"),
                    )),
            ),
        }
    }

    /// Рисует действие формы с общими стилями кнопок и собственным фокусом.
    fn button(
        &self,
        spec: (&'static str, &'static str, ButtonAppearance),
        focus: &FocusHandle,
        palette: Palette,
        cx: &Context<Self>,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let (id, key, appearance) = spec;
        let mut button = Button::new(id, self.language.tr(key));
        button.appearance = appearance;
        button.disabled = self.state == MailboxFormState::Pending;
        let view = cx.weak_entity();
        button
            .render(palette, Some(focus), move |window, app| {
                let _ = view.update(app, |form, cx| action(form, window, cx));
            })
            .debug_selector(move || id.into())
    }
}

impl Render for MailboxForm {
    /// Показывает общий диалог поверх списка почты с отдельным подтверждением результата.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if let Some(focus) = self.next_focus.take() {
            window.focus(&focus);
        }
        let palette = Palette::for_window(window, cx);
        let (title, submit, body) = self.content(palette, cx);
        let uncertain = matches!(self.state, MailboxFormState::Unconfirmed(_));
        let notice = self.invalid.map(|(_, key)| key).or(match self.state {
            MailboxFormState::Failed(key) | MailboxFormState::Unconfirmed(key) => Some(key),
            _ => None,
        });
        let body = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(notice.map(|key| {
                label(palette, TextRole::Caption, self.language.tr(key))
                    .text_color(palette.danger)
                    .debug_selector(|| "mail-mailbox-form-problem".into())
            }))
            .child(body);
        let submit_label = if self.state == MailboxFormState::Pending {
            "mail.mailboxForm.pending"
        } else if uncertain {
            "mail.mailboxForm.retry"
        } else {
            submit
        };
        let footer = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(px(8.))
            .child(self.button(
                (
                    "mail-mailbox-form-cancel",
                    "mail.mailboxForm.cancel",
                    ButtonAppearance::Neutral,
                ),
                &self.cancel_focus,
                palette,
                cx,
                Self::cancel,
            ))
            .children(uncertain.then(|| {
                self.button(
                    (
                        "mail-mailbox-form-check",
                        "mail.mailboxForm.checkStatus",
                        ButtonAppearance::Neutral,
                    ),
                    &self.check_focus,
                    palette,
                    cx,
                    |form, _, cx| form.check(cx),
                )
            }))
            .child(self.button(
                (
                    "mail-mailbox-form-submit",
                    submit_label,
                    ButtonAppearance::Primary,
                ),
                &self.submit_focus,
                palette,
                cx,
                |form, _, cx| form.submit(cx),
            ));
        div()
            .id("mail-mailbox-form-overlay")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .p(px(12.))
            .bg(gpui::black().opacity(0.28))
            .occlude()
            .child(
                dialog_card(
                    "mail-mailbox-form",
                    self.language.tr(title),
                    body,
                    footer,
                    palette,
                    window,
                )
                // В рабочем окне область почты начинается под общей верхней панелью.
                .max_h_full()
                .track_focus(&self.region)
                .tab_group()
                .capture_key_down(cx.listener(Self::handle_key))
                .child(
                    div()
                        .id("mail-mailbox-form-end")
                        .absolute()
                        .track_focus(&self.region_end),
                )
                .debug_selector(|| "mail-mailbox-form".into()),
            )
    }
}

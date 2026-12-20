//! Показывает выбор сервиса, форму Zulip и сверку неопределённого результата.
//! Каждым показом владеет один вход. Ключ используется только в форме и команде Core.

use gpui::{
    App, Context, Div, Entity, FocusHandle, Stateful, Subscription, Task, WeakEntity, Window, div,
    prelude::*, px,
};
use workspace_core::messenger::external_accounts::{
    ConnectZulip, ZulipConnectError, ZulipConnectReceipt, ZulipConnectState,
};

use crate::gpui_client::{
    contracts::AccountSession,
    preferences::{Language, Preferences},
    right_panel::RightPanel,
    runtime::{RequestError, RuntimeClient},
    ui::{
        Button, ButtonAppearance, ButtonProgress, Palette, TextInput, TextInputSubmitted, TextRole,
        activate, animation::Motion, checkbox::Checkbox, label,
    },
};

use super::ExternalAccounts;

/// Возвращает безопасную квитанцию локального чтения или сверки.
type Lookup = Result<Result<Option<ZulipConnectReceipt>, ZulipConnectError>, RequestError>;
/// Возвращает исход отправки и учитывает отказ очереди Runtime.
type Write = Result<Result<ZulipConnectReceipt, ZulipConnectError>, RequestError>;

/// Сервис, который пользователь выбирает для подключения к мессенджеру.
#[derive(Clone, Copy)]
enum Provider {
    Zulip, // Синхронизация чатов и истории Zulip.
}

/// Содержимое одного показа диалога.
enum Step {
    Inspecting,       // Прежде чем показать форму, смотрим незавершённую попытку.
    Provider,         // Пользователь выбирает подключаемый сервис.
    Zulip(ZulipForm), // Форма подтверждённого провайдера.
    Unknown,          // Исход команды проверяется чтением.
}

/// Локальная форма Zulip. При уходе ключ очищается, а поля уничтожаются.
struct ZulipForm {
    address: Entity<TextInput>, // Адрес сервера Zulip с путём, если он задан.
    email: Entity<TextInput>,   // Почта аккаунта Zulip.
    key: Entity<TextInput>,     // Маскированный ключ API.
    consent: bool,              // Пользователь подтверждает автоматическую синхронизацию истории.
    _submit: [Subscription; 3], // Enter в любом поле запускает ту же команду, что и кнопка.
}

impl ZulipForm {
    /// Собирает поля с подписками на отправку и ставит фокус на адрес сервера.
    fn new(language: Language, window: &mut Window, cx: &mut Context<ConnectDialog>) -> Self {
        let address = cx.new(|cx| {
            TextInput::new(
                "zulip-connect-address",
                language.tr("desktop.externalAccounts.addressHint"),
                false,
                cx,
            )
        });
        let email = cx.new(|cx| {
            TextInput::new(
                "zulip-connect-email",
                language.tr("desktop.externalAccounts.emailHint"),
                false,
                cx,
            )
        });
        let key = cx.new(|cx| {
            TextInput::new(
                "zulip-connect-key",
                language.tr("desktop.externalAccounts.keyHint"),
                true,
                cx,
            )
        });
        let submit = [&address, &email, &key].map(|field| {
            cx.subscribe_in(
                field,
                window,
                |view, _, _: &TextInputSubmitted, window, cx| {
                    view.submit(window, cx);
                },
            )
        });
        address.read(cx).focus(window);
        Self {
            address,
            email,
            key,
            consent: false,
            _submit: submit,
        }
    }

    /// Пропускает ввод, пока команда уже отправлена.
    fn set_enabled(&self, enabled: bool, app: &mut App) {
        for field in [&self.address, &self.email, &self.key] {
            field.update(app, |field, cx| field.set_enabled(enabled, cx));
        }
    }

    /// Стирает маскированное значение вместе с выделением и составным вводом.
    fn clear_key(&self, app: &mut App) {
        self.key.update(app, |field, cx| field.clear(cx));
    }
}

/// Модальное подключение, чья фоновая команда может закончиться после закрытия окна формы.
pub(super) struct ConnectDialog {
    host: WeakEntity<RightPanel>, // Стек проверяет, что открыт этот экземпляр модалки.
    page: WeakEntity<ExternalAccounts>, // Родитель получает подтверждение только для своего входа.
    session: AccountSession,      // Исходный владелец, проект и поколение.
    runtime: RuntimeClient,       // Ограниченная очередь, которая владеет сетевой командой.
    step: Step,                   // Содержимое текущего этапа.
    task: Option<Task<()>>,       // В модалке ожидается только одна операция.
    error: Option<&'static str>,  // Безопасный ключ перевода причины ошибки.
    provider_focus: FocusHandle,  // Фокус отдельного выбора сервиса.
    region: FocusHandle,          // Удерживает Escape внутри модалки во время ожидания ответа.
    focus_provider: bool,         // Первый показ или явный возврат к выбору.
    consent_focus: FocusHandle,   // Доступность подтверждения истории с клавиатуры.
    back_focus: FocusHandle,      // Кнопка возврата к выбору сервиса.
    primary_focus: FocusHandle,   // Кнопка отправки или сверки.
    close_focus: FocusHandle,     // Кнопка закрытия.
}

impl ConnectDialog {
    /// Проверяет локальную попытку и готовит диалог поверх списка того же аккаунта.
    pub(super) fn new(
        host: WeakEntity<RightPanel>,
        page: WeakEntity<ExternalAccounts>,
        session: AccountSession,
        runtime: RuntimeClient,
        region: FocusHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.on_release(|view, app| view.clear_key(app)).detach();
        let mut view = Self {
            host,
            page,
            session,
            runtime,
            step: Step::Inspecting,
            task: None,
            error: None,
            provider_focus: cx.focus_handle(),
            region,
            focus_provider: false,
            consent_focus: cx.focus_handle(),
            back_focus: cx.focus_handle(),
            primary_focus: cx.focus_handle(),
            close_focus: cx.focus_handle(),
        };
        view.inspect(cx);
        view
    }

    /// Указывает, что окно завершило чтение и показывает действие сверки.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_unknown_ready(&self) -> bool {
        matches!(self.step, Step::Unknown) && self.task.is_none()
    }

    /// Читает локальную несекретную попытку. При неизвестном результате повтор POST недоступен.
    fn inspect(&mut self, cx: &mut Context<Self>) {
        if self.task.is_some() {
            return;
        }
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        self.error = None;
        self.task = Some(cx.spawn(async move |view, cx| {
            let result = runtime
                .request(move |services| async move {
                    services
                        .messenger
                        .zulip_connection_attempt(
                            &services.sync,
                            &session.owner,
                            session.generation,
                        )
                        .await
                })
                .await;
            let _ = view.update(cx, |view, cx| view.inspected(result, cx));
        }));
        cx.notify();
    }

    /// Открывает сверку старой попытки или разрешает начать новую.
    fn inspected(&mut self, result: Lookup, cx: &mut Context<Self>) {
        self.task = None;
        match result {
            Ok(Ok(Some(receipt))) if matches!(receipt.state, ZulipConnectState::Unknown) => {
                self.step = Step::Unknown;
            }
            Ok(Ok(_)) => self.show_provider(),
            Ok(Err(error)) => self.error = Some(command_message(error)),
            Err(error) => self.error = Some(request_message(error)),
        }
        cx.notify();
    }

    /// Возвращает исходный выбор и восстанавливает его фокус.
    fn show_provider(&mut self) {
        self.step = Step::Provider;
        self.focus_provider = true;
        self.error = None;
    }

    /// Подготавливает отдельную форму выбранного провайдера.
    fn choose(&mut self, provider: Provider, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.step, Step::Provider) {
            return;
        }
        let language = Preferences::read_for(cx, &self.session.owner).language;
        match provider {
            Provider::Zulip => self.step = Step::Zulip(ZulipForm::new(language, window, cx)),
        }
        self.error = None;
        cx.notify();
    }

    /// Очищает ключ при закрытии формы независимо от пути закрытия.
    fn clear_key(&self, app: &mut App) {
        if let Step::Zulip(form) = &self.step {
            form.clear_key(app);
        }
    }

    /// Закрывает только этот показ и возвращает фокус кнопке подключения.
    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_key(cx);
        let id = cx.entity_id();
        let _ = self.host.update(cx, |host, cx| {
            if host.modal_has_entity(id) {
                host.close_modal(window, cx);
            }
        });
    }

    /// Отменяет ввод и возвращает выбор типа, если запись ещё не запущена.
    fn back(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        if self.task.is_none() {
            self.clear_key(cx);
            self.show_provider();
            cx.notify();
        }
    }

    /// Передаёт Core только проверенные поля после явного подтверждения синхронизации.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Step::Zulip(form) = &mut self.step else {
            return;
        };
        if !form.consent || self.task.is_some() {
            return;
        }
        let command = ConnectZulip::new(
            form.address.read(cx).text().to_owned(),
            form.email.read(cx).text().to_owned(),
            form.key.read(cx).text().to_owned(),
        );
        let input = match command {
            Ok(input) => input,
            Err(error) => {
                self.error = Some(command_message(error));
                cx.notify();
                return;
            }
        };
        form.clear_key(cx);
        form.set_enabled(false, cx);
        form.consent = false;
        // Отпускание Enter остаётся в модальной области, где оно не нажмёт другую кнопку.
        window.focus(&self.region);
        self.error = None;
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        self.task = Some(cx.spawn_in(window, async move |view, cx| {
            let result = runtime.connect_zulip(session, input).await;
            let _ = cx.update(|window, app| {
                let _ = view.update(app, |view, cx| view.submitted(result, window, cx));
            });
        }));
        cx.notify();
    }

    /// Разбирает результат записи в пределах исходного диалога.
    fn submitted(&mut self, result: Write, window: &mut Window, cx: &mut Context<Self>) {
        self.task = None;
        match result {
            Ok(Ok(receipt)) => self.apply_receipt(receipt, window, cx),
            Err(RequestError::Stopped) => self.step = Step::Unknown,
            Err(error) => self.show_submit_error(request_message(error), cx),
            Ok(Err(error)) => self.show_submit_error(command_message(error), cx),
        }
        cx.notify();
    }

    /// Оставляет адрес и email для исправления, а ключ вводится заново.
    fn show_submit_error(&mut self, message: &'static str, app: &mut App) {
        if let Step::Zulip(form) = &self.step {
            form.set_enabled(true, app);
        }
        self.error = Some(message);
    }

    /// Сверяет неизвестный результат, не отправляя ключ и новую команду.
    fn check(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !matches!(self.step, Step::Unknown) || self.task.is_some() {
            return;
        }
        window.focus(&self.region);
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        self.error = None;
        self.task = Some(cx.spawn_in(window, async move |view, cx| {
            let result = runtime
                .request(move |services| async move {
                    services
                        .messenger
                        .check_zulip_connection(&services.sync, &session.owner, session.generation)
                        .await
                })
                .await;
            let _ = cx.update(|window, app| {
                let _ = view.update(app, |view, cx| view.checked(result, window, cx));
            });
        }));
        cx.notify();
    }

    /// Учитывает новую квитанцию или сохраняет отдельное состояние сверки.
    fn checked(&mut self, result: Lookup, window: &mut Window, cx: &mut Context<Self>) {
        self.task = None;
        match result {
            Ok(Ok(Some(receipt))) => self.apply_receipt(receipt, window, cx),
            Ok(Ok(None)) => self.show_provider(),
            Ok(Err(ZulipConnectError::Forbidden)) => {
                self.error = Some("desktop.externalAccounts.forbidden")
            }
            Ok(Err(ZulipConnectError::Unsupported)) => {
                self.error = Some("desktop.externalAccounts.unsupported")
            }
            Ok(Err(error)) => self.error = Some(command_message(error)),
            Err(error) => self.error = Some(request_message(error)),
        }
        cx.notify();
    }

    /// Подтверждение записи закрывает форму, а состояние провайдера остаётся в списке.
    fn apply_receipt(
        &mut self,
        receipt: ZulipConnectReceipt,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match receipt.state {
            ZulipConnectState::Accepted => {
                let id = cx.entity_id();
                if self
                    .host
                    .upgrade()
                    .is_some_and(|host| host.read(cx).modal_has_entity(id))
                {
                    let _ = self.page.update(cx, ExternalAccounts::connection_saved);
                    self.close(window, cx);
                }
            }
            ZulipConnectState::Unknown => self.step = Step::Unknown,
        }
    }

    /// Включает или снимает согласие с автоматическим импортом, пока форма доступна.
    fn toggle_consent(&mut self, cx: &mut Context<Self>) {
        if self.task.is_none()
            && let Step::Zulip(form) = &mut self.step
        {
            form.consent = !form.consent;
            cx.notify();
        }
    }

    /// Связывает кнопку с живым экземпляром диалога.
    fn action(
        &self,
        id: &'static str,
        button: Button,
        focus: &FocusHandle,
        palette: Palette,
        effect: fn(&mut Self, &mut Window, &mut Context<Self>),
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let view = cx.weak_entity();
        button
            .render(palette, Some(focus), move |window, app| {
                let _ = view.update(app, |view, cx| effect(view, window, cx));
            })
            .debug_selector(move || id.into())
    }

    /// Рисует доступный тип и передаёт типизированное действие отдельной форме.
    fn provider_choice(
        &self,
        provider: Provider,
        palette: Palette,
        language: Language,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let Provider::Zulip = provider;
        let view = cx.weak_entity();
        Button::new(
            "zulip-connect-provider",
            language.tr("desktop.externalAccounts.provider"),
        )
        .render(palette, Some(&self.provider_focus), move |window, app| {
            let _ = view.update(app, |view, cx| view.choose(provider, window, cx));
        })
        .justify_start()
        .debug_selector(|| "zulip-connect-provider".into())
    }

    /// Рисует поля конкретного сервиса и явное подтверждение загрузки всей истории.
    fn zulip_fields(
        &self,
        form: &ZulipForm,
        palette: Palette,
        language: Language,
        cx: &Context<Self>,
    ) -> Div {
        let consent = div()
            .id("zulip-connect-consent")
            .debug_selector(|| "zulip-connect-consent".into())
            .flex()
            .gap_2()
            .items_start()
            .child(Checkbox::square(
                "zulip-import-checkbox",
                form.consent,
                palette,
                Motion::from_preference(Preferences::animations_enabled(cx)),
            ))
            .child(
                label(
                    palette,
                    TextRole::Body,
                    language.tr("desktop.externalAccounts.confirmImport"),
                )
                .min_w_0(),
            );
        let consent = if self.task.is_some() {
            consent
        } else {
            let view = cx.weak_entity();
            activate(
                consent,
                Some(&self.consent_focus),
                palette,
                move |_, app| {
                    let _ = view.update(app, Self::toggle_consent);
                },
            )
        };
        div()
            .flex()
            .flex_col()
            .gap_4()
            .child(form_field(
                palette,
                language.tr("desktop.externalAccounts.address"),
                form.address.clone(),
            ))
            .child(form_field(
                palette,
                language.tr("desktop.externalAccounts.email"),
                form.email.clone(),
            ))
            .child(form_field(
                palette,
                language.tr("desktop.externalAccounts.apiKey"),
                form.key.clone(),
            ))
            .child(consent)
    }

    /// Показывает подходящее к этапу главное действие.
    fn primary(
        &self,
        palette: Palette,
        language: Language,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let busy = self.task.is_some();
        let (id, caption, disabled, effect): (
            _,
            _,
            _,
            fn(&mut Self, &mut Window, &mut Context<Self>),
        ) = match &self.step {
            Step::Zulip(form) => (
                "zulip-connect-submit",
                if busy {
                    "desktop.externalAccounts.submitting"
                } else {
                    "desktop.externalAccounts.submit"
                },
                busy || !form.consent,
                Self::submit,
            ),
            Step::Unknown => (
                "zulip-connect-check",
                "desktop.externalAccounts.check",
                busy,
                Self::check,
            ),
            Step::Inspecting if self.error.is_some() => (
                "zulip-connect-inspect",
                "desktop.externalAccounts.retry",
                busy,
                |view, _, cx| view.inspect(cx),
            ),
            _ => return None,
        };
        let mut button = Button::new(id, language.tr(caption));
        button.appearance = ButtonAppearance::Primary;
        button.disabled = disabled;
        if busy {
            button = button.with_progress(
                ButtonProgress::Indeterminate,
                Preferences::animations_enabled(cx),
            );
        }
        Some(self.action(id, button, &self.primary_focus, palette, effect, cx))
    }
}

impl Render for ConnectDialog {
    /// Показывает модалку по шаблону профиля, включая узкие окна и длинные подписи.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.focus_provider) {
            window.focus(&self.provider_focus);
        }
        let language = Preferences::read_for(cx, &self.session.owner).language;
        let palette = Palette::for_window(window, cx);
        let mut close = Button::new(
            "zulip-connect-close",
            language.tr("desktop.externalAccounts.close"),
        );
        close.appearance = ButtonAppearance::Ghost;
        let mut back = Button::new(
            "zulip-connect-back",
            language.tr("desktop.externalAccounts.back"),
        );
        back.appearance = ButtonAppearance::Ghost;
        back.disabled = self.task.is_some();
        let body = match &self.step {
            Step::Provider => div()
                .flex()
                .flex_col()
                .gap_2()
                .child(label(
                    palette,
                    TextRole::Label,
                    language.tr("desktop.externalAccounts.selectProvider"),
                ))
                .child(self.provider_choice(Provider::Zulip, palette, language, cx)),
            Step::Zulip(form) => self.zulip_fields(form, palette, language, cx),
            Step::Unknown => label(
                palette,
                TextRole::Body,
                language.tr("desktop.externalAccounts.unknown"),
            )
            .debug_selector(|| "zulip-connect-unknown".into()),
            Step::Inspecting if self.task.is_some() => label(
                palette,
                TextRole::Body,
                language.tr("desktop.externalAccounts.inspecting"),
            ),
            Step::Inspecting => div(),
        };
        div()
            .id("zulip-connect-dialog")
            .debug_selector(|| "zulip-connect-dialog".into())
            .w(px(448.).min((window.viewport_size().width - px(24.)).max(px(0.))))
            .max_h((window.viewport_size().height - px(24.)).max(px(0.)))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .rounded(px(10.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.surface)
            .shadow_md()
            .child(
                div()
                    .flex_none()
                    .px_5()
                    .py_4()
                    .border_b_1()
                    .border_color(palette.border)
                    .child(label(
                        palette,
                        TextRole::Heading,
                        language.tr("desktop.externalAccounts.connectTitle"),
                    )),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .px_5()
                    .py_4()
                    .child(body)
                    .children(self.error.map(|error| {
                        label(palette, TextRole::Body, language.tr(error))
                            .text_color(palette.danger)
                            .debug_selector(move || error.into())
                    })),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_wrap()
                    .justify_end()
                    .gap_2()
                    .px_5()
                    .py_3()
                    .border_t_1()
                    .border_color(palette.border)
                    .when(matches!(self.step, Step::Zulip(_)), |footer| {
                        footer.child(self.action(
                            "zulip-connect-back",
                            back,
                            &self.back_focus,
                            palette,
                            Self::back,
                            cx,
                        ))
                    })
                    .child(self.action(
                        "zulip-connect-close",
                        close,
                        &self.close_focus,
                        palette,
                        Self::close,
                        cx,
                    ))
                    .children(self.primary(palette, language, cx)),
            )
    }
}

/// Подписывает штатное поле ввода в той же последовательности, что и форма входа.
fn form_field(palette: Palette, caption: &'static str, control: Entity<TextInput>) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(label(palette, TextRole::Label, caption))
        .child(control)
}

/// Показывает причину, не зависящую от текста ответа Workspace или Zulip.
fn command_message(error: ZulipConnectError) -> &'static str {
    match error {
        ZulipConnectError::Temporary => "desktop.externalAccounts.unavailable",
        ZulipConnectError::InvalidInput => "desktop.externalAccounts.invalidZulipInput",
        ZulipConnectError::Busy => "desktop.externalAccounts.connectBusy",
        ZulipConnectError::LocalStorage => "desktop.externalAccounts.connectStorage",
        ZulipConnectError::Auth(_) | ZulipConnectError::Unauthorized => {
            "desktop.externalAccounts.signIn"
        }
        ZulipConnectError::Forbidden => "desktop.externalAccounts.connectForbidden",
        ZulipConnectError::Unsupported => "desktop.externalAccounts.connectUnsupported",
        ZulipConnectError::Rejected(_) => "desktop.externalAccounts.connectRejected",
    }
}

/// Различает занятую очередь и прекращение фоновой работы.
fn request_message(error: RequestError) -> &'static str {
    match error {
        RequestError::Busy => "desktop.externalAccounts.connectBusy",
        RequestError::Stopped => "desktop.externalAccounts.connectStopped",
    }
}

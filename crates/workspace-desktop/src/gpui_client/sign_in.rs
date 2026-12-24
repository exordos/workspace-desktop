//! Показывает шаги входа в Workspace и передаёт данные рабочему потоку.
//! Сначала описаны состояние формы и переходы, затем её разметка и действия.

use futures::channel::oneshot;
use gpui::{
    App, Context, Div, Entity, EventEmitter, FocusHandle, KeyBinding, ScrollHandle, Stateful,
    Subscription, Task, Window, div, prelude::*, px,
};
use uuid::Uuid;
use workspace_core::{auth::SessionRecoveryControl, context::OwnerContext};

use super::{
    contracts::AccountSession,
    platform_window::header::WindowHeader,
    preferences::{Language, Preferences},
    runtime::{LoginAttempt, LoginError, RuntimeClient},
    ui::{
        Button, ButtonAppearance, Icon, Palette, TextInput, TextInputChanged, TextInputSubmitted,
        TextRole, dialog_card, label,
    },
};

gpui::actions!(workspace_sign_in, [Back]);

const KEY_CONTEXT: &str = "WorkspaceSignIn";
const PUBLIC_ORGANIZATION_URL: &str = "https://workspace.exordos.com";

/// Шаг формы и данные, которые нужны, пока он открыт.
enum Step {
    Server,      // Указываем адрес Workspace.
    Credentials, // Вводим логин и пароль для этого адреса.
    Otp,         // Вводим код только по запросу IAM.
    Project {
        attempt: LoginAttempt, // Содержит доступные проекты и отменяет попытку при удалении.
        selected: usize,       // Индекс выбранного проекта в списке этой попытки.
        focus: Vec<FocusHandle>, // Устойчивый фокус каждой строки списка.
        scroll: ScrollHandle,  // Прокрутка, которая показывает фокус при обходе клавишей Tab.
        focused: Option<usize>, // Последняя сфокусированная строка, если фокус в списке.
    },
    Finished, // Вход сохранён. Оболочка ждёт опубликованный снимок сессий.
}

/// Сведения о регистрации на выбранном сервере, которые приходят независимо от входа.
enum Registration {
    Hidden, // Сервер ещё не выбран либо доступной ссылки нет.
    Loading {
        id: Uuid,        // Номер запроса для отсечения ответа от предыдущего сервера.
        _task: Task<()>, // Удаление прекращает ожидание ответа.
    },
    Available(String), // HTTPS-адрес регистрации из публичных настроек выбранного сервера.
}

/// Результат формы, который меняет маршрут окна.
pub(super) enum SignInAction {
    Cancel,              // Пользователь закрыл форму входа, открытую поверх рабочего контекста.
    Saved(OwnerContext), // Auth сохранил вход для этого сервера, пользователя и проекта.
}

/// Причина появления формы, от которой зависят её первый шаг и возможность отмены.
enum Purpose {
    First,      // В профиле пока нет сохранённых аккаунтов.
    AddAccount, // Вход добавляется из рабочего окна.
    Recovery {
        session: AccountSession, // Точный просроченный вход и его прежний проект.
        dialog: bool,            // Восстановление другого аккаунта показано в диалоге.
    },
}

/// Согласует отмену восстановления и отдаёт результат записи оболочке при переходе на другой экран.
struct RecoveryRequest {
    control: SessionRecoveryControl, // Общая с авторизацией граница начала записи.
    completion: oneshot::Receiver<Result<(), LoginError>>, // Результат записи после закрытия формы.
}

/// Состояние одной формы. Аккаунты, токены и проверка доступа остаются в авторизации.
pub(super) struct SignIn {
    purpose: Purpose,                          // Для какого входа открыта эта форма.
    runtime: RuntimeClient,                    // Рабочий поток открытого профиля.
    step: Step,                                // Видимая часть формы.
    server: Entity<TextInput>, // Адрес Workspace, после проверки хранится в нормализованном виде.
    login: Entity<TextInput>,  // Логин, сохраняется при возврате к полям учётных данных.
    password: Entity<TextInput>, // Пароль нужен до завершения проверки, включая шаг OTP.
    otp: Entity<TextInput>,    // Одноразовый код, очищается после ответа и при возврате.
    request: Option<(Uuid, Task<()>)>, // Одно ожидание ответа. Удаление отменяет ожидание.
    recovery_request: Option<RecoveryRequest>, // Состояние отправки формы восстановления.
    registration: Registration, // Ссылка на регистрацию и её отдельный запрос.
    issue: Option<LoginError>, // Категория ошибки для сообщения и рамки проблемного поля.
    focus_step: bool,          // Переместить фокус на поле нового шага в ближайшем кадре.
    _input_subscriptions: Vec<Subscription>, // Обновляют кнопки при вводе и передают Enter.
}

impl EventEmitter<SignInAction> for SignIn {}

impl Drop for SignIn {
    /// При закрытии окна останавливает восстановление, пока авторизация не начала запись.
    fn drop(&mut self) {
        self.try_cancel_recovery();
    }
}

impl SignIn {
    /// Создаёт форму с пустым адресом или адресом Workspace для повторного входа.
    pub(super) fn new(
        runtime: RuntimeClient,
        server_hint: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Self {
        let server = cx
            .new(|cx| TextInput::new("sign-in-server", "https://workspace.example.com", false, cx));
        if let Some(value) = server_hint {
            server.update(cx, |input, cx| input.set_text(value, cx));
        }
        let language = Preferences::read(cx).language;
        let login = cx.new(|cx| {
            TextInput::new(
                "sign-in-login",
                language.tr("desktop.auth.loginPlaceholder"),
                false,
                cx,
            )
        });
        let password = cx.new(|cx| {
            TextInput::new(
                "sign-in-password",
                language.tr("desktop.auth.passwordPlaceholder"),
                true,
                cx,
            )
        });
        let otp = cx.new(|cx| TextInput::new("sign-in-otp", "000000", true, cx));

        let mut subscriptions = Vec::new();
        for field in [&server, &login, &password, &otp] {
            subscriptions.push(
                cx.subscribe(field, |view, field, _: &TextInputChanged, cx| {
                    view.input_changed(field, cx);
                }),
            );
            subscriptions.push(cx.subscribe(field, |view, _, _: &TextInputSubmitted, cx| {
                view.submit(cx);
            }));
        }

        Self {
            purpose: Purpose::First,
            runtime,
            step: Step::Server,
            server,
            login,
            password,
            otp,
            request: None,
            recovery_request: None,
            registration: Registration::Hidden,
            issue: None,
            focus_step: true,
            _input_subscriptions: subscriptions,
        }
    }

    /// Начинает дополнительный вход с пустым адресом и кнопкой возврата.
    pub(super) fn add_account(runtime: RuntimeClient, cx: &mut Context<Self>) -> Self {
        let mut form = Self::new(runtime, None, cx);
        form.purpose = Purpose::AddAccount;
        form
    }

    /// Начинает повторный вход с известным сервером и, если он сохранён, логином.
    pub(super) fn recover(
        runtime: RuntimeClient,
        session: AccountSession,
        login: Option<&str>,
        dialog: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut form = Self::new(runtime, Some(&session.owner.server), cx);
        if let Some(login) = login {
            form.login.update(cx, |input, cx| input.set_text(login, cx));
        }
        form.purpose = Purpose::Recovery { session, dialog };
        form.step = Step::Credentials;
        form
    }

    /// Привязывает Escape к возврату только внутри формы входа.
    pub(super) fn bind_keys(app: &mut App) {
        app.bind_keys([KeyBinding::new("escape", Back, Some(KEY_CONTEXT))]);
    }

    /// Принимает в OTP шесть цифр, в том числе при вставке кода с пробелами.
    fn input_changed(&self, field: Entity<TextInput>, cx: &mut Context<Self>) {
        if field == self.otp && !field.read(cx).is_composing() {
            let code = field.read(cx).text();
            let digits: String = code.chars().filter(char::is_ascii_digit).take(6).collect();
            if digits != code {
                field.update(cx, |input, cx| input.set_text(&digits, cx));
            }
        }
        cx.notify();
    }

    /// Разрешает подтверждение только после ввода данных текущего шага.
    fn can_submit(&self, cx: &Context<Self>) -> bool {
        self.request.is_none()
            && match self.step {
                Step::Server => !self.server.read(cx).text().trim().is_empty(),
                Step::Credentials => {
                    !self.login.read(cx).text().trim().is_empty()
                        && !self.password.read(cx).text().is_empty()
                }
                Step::Otp => {
                    let code = self.otp.read(cx).text();
                    code.len() == 6 && code.bytes().all(|byte| byte.is_ascii_digit())
                }
                Step::Project { .. } => true,
                Step::Finished => false,
            }
    }

    /// Направляет клик основной кнопки и Enter в одну операцию текущего шага.
    fn submit(&mut self, cx: &mut Context<Self>) {
        if !self.can_submit(cx)
            || [&self.server, &self.login, &self.password, &self.otp]
                .iter()
                .any(|field| field.read(cx).is_composing())
        {
            return;
        }
        self.set_issue(None, cx);
        match &self.step {
            Step::Server => self.confirm_server(cx),
            Step::Credentials => self.submit_credentials(false, cx),
            Step::Otp => self.submit_credentials(true, cx),
            Step::Project {
                attempt, selected, ..
            } => {
                let project = &attempt.projects()[*selected];
                self.confirm_project(attempt.id(), project.id.clone(), cx);
            }
            Step::Finished => {}
        }
        cx.notify();
    }

    /// Проверяет адрес через правила IAM и сохраняет точный origin для следующих запросов.
    fn confirm_server(&mut self, cx: &mut Context<Self>) {
        let address = self.server.read(cx).text().trim();
        match self.runtime.validate_login_server(address) {
            Ok(address) => {
                self.server
                    .update(cx, |input, cx| input.set_text(&address, cx));
                self.step = Step::Credentials;
                self.focus_step = true;
                self.load_registration(address, cx);
            }
            Err(error) => {
                self.set_issue(Some(error), cx);
                self.focus_step = true;
            }
        }
    }

    /// Ищет ссылку для подтверждённого адреса, оставляя поля входа доступными.
    fn load_registration(&mut self, address: String, cx: &mut Context<Self>) {
        let runtime = self.runtime.clone();
        let id = Uuid::new_v4();
        let task = cx.spawn(async move |view, cx| {
            let url = runtime.registration_url(address).await.ok().flatten();
            let _ = view.update(cx, |view, cx| view.registration_received(id, url, cx));
        });
        self.registration = Registration::Loading { id, _task: task };
    }

    /// Показывает ссылку только для текущего запроса настроек организации.
    fn registration_received(&mut self, id: Uuid, url: Option<String>, cx: &mut Context<Self>) {
        if matches!(self.registration, Registration::Loading { id: current, .. } if current == id) {
            self.registration = url.map_or(Registration::Hidden, Registration::Available);
            cx.notify();
        }
    }

    /// Подсвечивает поля, которые пользователь может исправить после отклонения данных.
    fn set_issue(&mut self, issue: Option<LoginError>, cx: &mut Context<Self>) {
        self.issue = issue;
        let credentials = issue == Some(LoginError::InvalidCredentials);
        for (field, invalid) in [
            (&self.server, issue == Some(LoginError::InvalidServer)),
            (&self.login, credentials),
            (&self.password, credentials),
            (&self.otp, issue == Some(LoginError::InvalidOtp)),
        ] {
            field.update(cx, |input, cx| input.set_invalid(invalid, cx));
        }
    }

    /// Замораживает поля на время проверки, чтобы ответ относился к введённым данным.
    fn set_input_enabled(&self, enabled: bool, cx: &mut Context<Self>) {
        for field in [&self.login, &self.password, &self.otp] {
            field.update(cx, |input, cx| input.set_enabled(enabled, cx));
        }
    }

    /// Проверяет логин и пароль либо подтверждает уже запрошенный OTP.
    fn submit_credentials(&mut self, use_otp: bool, cx: &mut Context<Self>) {
        let runtime = self.runtime.clone();
        let server = self.server.read(cx).text().to_owned();
        let login = self.login.read(cx).text().trim().to_owned();
        let password = self.password.read(cx).text().to_owned();
        let otp = use_otp.then(|| self.otp.read(cx).text().to_owned());
        let op_id = Uuid::new_v4();
        let recovery = match &self.purpose {
            Purpose::Recovery { session, .. } => {
                let control = SessionRecoveryControl::default();
                let (finished, completion) = oneshot::channel();
                self.recovery_request = Some(RecoveryRequest {
                    control: control.clone(),
                    completion,
                });
                Some((session.clone(), control, finished))
            }
            _ => None,
        };

        self.set_input_enabled(false, cx);
        let task = cx.spawn(async move |view, cx| {
            if let Some((session, control, finished)) = recovery {
                let result = runtime
                    .recover_session(session, login, password, otp, control)
                    .await;
                let _ = finished.send(result.as_ref().map(|_| ()).map_err(|error| *error));
                let _ = view.update(cx, |view, cx| view.recovery_received(op_id, result, cx));
            } else {
                let result = runtime.begin_login(server, login, password, otp).await;
                let _ = view.update(cx, |view, cx| view.projects_received(op_id, result, cx));
            }
        });
        self.request = Some((op_id, task));
    }

    /// Принимает результат восстановления, сохраняя возможность повторить ввод или ввести OTP.
    fn recovery_received(
        &mut self,
        op_id: Uuid,
        result: Result<OwnerContext, LoginError>,
        cx: &mut Context<Self>,
    ) {
        if !self.finish_request(op_id) {
            return;
        }
        self.set_input_enabled(true, cx);
        self.otp.update(cx, TextInput::clear);
        match result {
            Ok(_) => {
                self.password.update(cx, TextInput::clear);
                self.step = Step::Finished;
            }
            Err(error) => self.credentials_error(error, cx),
        }
        self.focus_step = true;
        cx.notify();
    }

    /// Открывает следующий шаг либо восстанавливает возможность повторить проверку.
    fn projects_received(
        &mut self,
        op_id: Uuid,
        result: Result<LoginAttempt, LoginError>,
        cx: &mut Context<Self>,
    ) {
        if !self.finish_request(op_id) {
            return;
        }
        self.set_input_enabled(true, cx);
        self.otp.update(cx, TextInput::clear);
        match result {
            Ok(attempt) => {
                self.password.update(cx, TextInput::clear);
                let focus = attempt
                    .projects()
                    .iter()
                    .map(|_| cx.focus_handle())
                    .collect();
                self.step = Step::Project {
                    attempt,
                    selected: 0,
                    focus,
                    scroll: ScrollHandle::new(),
                    focused: None,
                };
            }
            Err(error) => self.credentials_error(error, cx),
        }
        self.focus_step = true;
        cx.notify();
    }

    /// Показывает отказ проверки и оставляет пароль только для допустимого повтора того же шага.
    fn credentials_error(&mut self, error: LoginError, cx: &mut Context<Self>) {
        if error == LoginError::OtpRequired {
            self.step = Step::Otp;
            return;
        }
        let can_retry = matches!(error, LoginError::TemporarilyUnavailable | LoginError::Busy)
            || (matches!(self.step, Step::Otp) && error == LoginError::InvalidOtp);
        if !can_retry {
            self.password.update(cx, TextInput::clear);
            self.step = Step::Credentials;
        }
        self.set_issue(Some(error), cx);
    }

    /// Принимает только ответ операции, которая всё ещё относится к открытому шагу.
    fn finish_request(&mut self, op_id: Uuid) -> bool {
        if !self
            .request
            .as_ref()
            .is_some_and(|(current, _)| *current == op_id)
        {
            return false;
        }
        self.request = None;
        self.recovery_request = None;
        true
    }

    /// Передаёт IAM выбор из списка той же попытки входа.
    fn confirm_project(
        &mut self,
        attempt: workspace_core::auth::LoginAttemptId,
        project_id: String,
        cx: &mut Context<Self>,
    ) {
        let runtime = self.runtime.clone();
        let op_id = Uuid::new_v4();
        let task = cx.spawn(async move |view, cx| {
            let result = runtime.complete_login(attempt, project_id).await;
            let _ = view.update(cx, |view, cx| view.project_confirmed(op_id, result, cx));
        });
        self.request = Some((op_id, task));
    }

    /// Показывает ошибку выбора или ждёт, пока оболочка увидит новый активный вход.
    fn project_confirmed(
        &mut self,
        op_id: Uuid,
        result: Result<OwnerContext, LoginError>,
        cx: &mut Context<Self>,
    ) {
        if !self.finish_request(op_id) {
            return;
        }
        match result {
            Ok(owner) => {
                self.step = Step::Finished;
                cx.emit(SignInAction::Saved(owner));
            }
            Err(error) => {
                self.set_issue(Some(error), cx);
                if !matches!(
                    error,
                    LoginError::Busy
                        | LoginError::TemporarilyUnavailable
                        | LoginError::UnknownProject
                ) {
                    self.step = Step::Credentials;
                }
                self.focus_step = true;
            }
        }
        cx.notify();
    }

    /// Возвращает к предыдущему шагу и очищает секреты закрытого шага.
    fn back(&mut self, cx: &mut Context<Self>) {
        let previous = match self.step {
            Step::Server => {
                if matches!(self.purpose, Purpose::AddAccount) {
                    cx.emit(SignInAction::Cancel);
                }
                return;
            }
            Step::Finished => return,
            Step::Credentials if matches!(self.purpose, Purpose::Recovery { .. }) => {
                if matches!(self.purpose, Purpose::Recovery { dialog: true, .. }) {
                    self.cancel_recovery(cx);
                }
                return;
            }
            Step::Credentials => Step::Server,
            Step::Otp => Step::Credentials,
            // Фиксация сессии уже могла начаться, поэтому ждём её итог.
            Step::Project { .. } if self.request.is_some() => return,
            Step::Project { .. } => Step::Credentials,
        };
        if !self.try_cancel_recovery() {
            cx.notify();
            return;
        }
        self.request = None;
        self.recovery_request = None;
        self.set_input_enabled(true, cx);
        self.password.update(cx, TextInput::clear);
        self.otp.update(cx, TextInput::clear);
        if matches!(previous, Step::Server) {
            self.login.update(cx, TextInput::clear);
            self.registration = Registration::Hidden;
        }
        self.step = previous;
        self.set_issue(None, cx);
        self.focus_step = true;
        cx.notify();
    }

    /// Останавливает ожидание IAM до того, как оболочка снимет диалог.
    fn cancel_recovery(&mut self, cx: &mut Context<Self>) {
        if !self.try_cancel_recovery() {
            cx.notify();
            return;
        }
        self.request = None;
        self.recovery_request = None;
        self.password.update(cx, TextInput::clear);
        self.otp.update(cx, TextInput::clear);
        cx.emit(SignInAction::Cancel);
    }

    /// Запрашивает отмену до начала фиксации входа.
    pub(super) fn try_cancel_recovery(&self) -> bool {
        !matches!(self.step, Step::Finished)
            && self
                .recovery_request
                .as_ref()
                .is_none_or(|request| request.control.try_cancel())
    }

    /// Передаёт оболочке результат записи, которая продолжается после перехода с формы.
    pub(super) fn take_recovery_completion(
        &mut self,
    ) -> Option<oneshot::Receiver<Result<(), LoginError>>> {
        if !self.recovery_is_committing() {
            return None;
        }
        let (_, task) = self.request.take()?;
        task.detach();
        self.recovery_request
            .take()
            .map(|request| request.completion)
    }

    /// Сообщает, что началось сохранение и кнопкам закрытия нужно дождаться результата.
    fn recovery_is_committing(&self) -> bool {
        self.recovery_request
            .as_ref()
            .is_some_and(|request| request.control.is_committing())
    }

    /// Переносит фокус на видимое поле либо на текущий проект при смене шага.
    fn focus_current_step(&mut self, window: &mut Window, cx: &Context<Self>) {
        if !std::mem::take(&mut self.focus_step) {
            return;
        }
        match &self.step {
            Step::Server => self.server.read(cx).focus(window),
            Step::Credentials if self.login.read(cx).text().trim().is_empty() => {
                self.login.read(cx).focus(window)
            }
            Step::Credentials => self.password.read(cx).focus(window),
            Step::Otp => self.otp.read(cx).focus(window),
            Step::Project {
                selected, focus, ..
            } => window.focus(&focus[*selected]),
            Step::Finished => {}
        }
    }

    /// Прокручивает список при смене фокуса, оставляя свободную прокрутку мышью.
    fn keep_project_in_view(&mut self, window: &Window) {
        if let Step::Project {
            focus,
            focused,
            scroll,
            ..
        } = &mut self.step
        {
            let next = focus.iter().position(|handle| handle.is_focused(window));
            if next != *focused {
                *focused = next;
                if let Some(index) = next {
                    scroll.scroll_to_item(index);
                }
            }
        }
    }

    /// Использует язык восстанавливаемого аккаунта, даже когда на фоне открыт другой вход.
    pub(super) fn language(&self, app: &App) -> Language {
        match &self.purpose {
            Purpose::Recovery { session, .. } => {
                Preferences::read_for(app, &session.owner).language
            }
            _ => Preferences::read(app).language,
        }
    }

    /// Даёт сценарию проверки шаг OTP и текущую ошибку после ответа IAM.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn verification_state_for_test(&self) -> (bool, Option<LoginError>) {
        (matches!(self.step, Step::Otp), self.issue)
    }

    /// Возвращает подсказку и текст кнопки независимо от геометрии формы.
    fn copy(&self, language: Language) -> (&'static str, &'static str) {
        let (hint, button) = match self.step {
            Step::Server => ("auth.organizationStepHint", "common.next"),
            Step::Credentials if matches!(self.purpose, Purpose::Recovery { .. }) => {
                ("desktop.auth.recoveryHint", "desktop.auth.recover")
            }
            Step::Credentials => ("desktop.auth.credentialsHint", "common.next"),
            Step::Otp => ("desktop.auth.otpHint", "desktop.auth.confirm"),
            Step::Project { .. } => ("auth.projectStepHint", "auth.login"),
            Step::Finished => return (language.tr("desktop.auth.connecting"), ""),
        };
        (
            language.tr(hint),
            language.tr(if self.recovery_is_committing() {
                "desktop.auth.recoverySaving"
            } else if self.request.is_some() {
                "auth.loginLoading"
            } else {
                button
            }),
        )
    }

    /// Рисует только поля видимого шага, чтобы Tab не попадал в скрытые поля.
    fn fields(&self, palette: Palette, language: Language, cx: &Context<Self>) -> Div {
        let body = div().flex().flex_col().gap_4();
        let context = || {
            let server = self.server.read(cx).text();
            let caption = match &self.purpose {
                Purpose::Recovery { session, .. } => {
                    format!("{server} · {}", session.owner.project_id)
                }
                _ => server.to_owned(),
            };
            label(palette, TextRole::Caption, caption)
                .w_full()
                .min_w_0()
                .overflow_hidden()
        };
        match &self.step {
            Step::Server => body.child(form_field(
                palette,
                language.tr("desktop.auth.workspaceAddress"),
                self.server.clone(),
            )),
            Step::Credentials => body
                .child(context())
                .child(form_field(
                    palette,
                    language.tr("auth.emailOrLogin"),
                    self.login.clone(),
                ))
                .child(form_field(
                    palette,
                    language.tr("auth.password"),
                    self.password.clone(),
                )),
            Step::Otp => body
                .children(matches!(self.purpose, Purpose::Recovery { .. }).then(context))
                .child(form_field(
                    palette,
                    language.tr("desktop.auth.otpLabel"),
                    self.otp.clone(),
                )),
            Step::Project {
                attempt,
                selected,
                focus,
                scroll,
                ..
            } => body.child(form_field(
                palette,
                language.tr("auth.selectProject"),
                self.projects(attempt, *selected, focus, scroll, palette, cx),
            )),
            Step::Finished => body,
        }
    }

    /// Показывает доступные проекты, выделяет выбранный и ограничивает высоту списка.
    fn projects(
        &self,
        attempt: &LoginAttempt,
        selected: usize,
        focus: &[FocusHandle],
        scroll: &ScrollHandle,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let target = cx.weak_entity();
        div()
            .id("sign-in-projects")
            .max_h(px(180.))
            .overflow_y_scroll()
            .track_scroll(scroll)
            .flex()
            .flex_col()
            .gap_1()
            .children(
                attempt
                    .projects()
                    .iter()
                    .enumerate()
                    .map(|(index, project)| {
                        let selected = selected == index;
                        let target = target.clone();
                        let name = project.name.clone();
                        let mut button = Button::new(("sign-in-project", index), name.clone());
                        button.disabled = self.request.is_some();
                        button.icon = selected.then_some(Icon::Check);
                        button
                            .render(palette, Some(&focus[index]), move |_, app| {
                                let _ = target.update(app, |view, cx| {
                                    if let Step::Project { selected, .. } = &mut view.step {
                                        *selected = index;
                                        cx.notify();
                                    }
                                });
                            })
                            .flex_none()
                            .justify_start()
                            .when(selected, |row| row.bg(palette.card_selected))
                            .debug_selector(move || format!("sign-in-project-{index}"))
                            .tooltip(move |_, app| {
                                super::ui::popup::tooltip(palette, name.clone().into(), app)
                            })
                    }),
            )
    }

    /// Предлагает подставить адрес организации, указанный при сборке.
    fn default_organization_action(
        &self,
        palette: Palette,
        language: Language,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        let address = option_env!("DEFAULT_LOGIN_ORGANIZATION_URL")
            .unwrap_or(PUBLIC_ORGANIZATION_URL)
            .trim();
        if !matches!(self.step, Step::Server) || address.is_empty() {
            return None;
        }

        let caption = if address == PUBLIC_ORGANIZATION_URL {
            "Exordos Core Public"
        } else {
            language.tr("desktop.auth.defaultOrganization")
        };
        let target = cx.weak_entity();
        Some(
            Button::new("sign-in-default-organization", caption)
                .render(palette, None, move |_, app| {
                    let _ = target.update(app, |view, cx| {
                        view.server
                            .update(cx, |input, cx| input.set_text(address, cx));
                        view.set_issue(None, cx);
                        cx.notify();
                    });
                })
                .debug_selector(|| "sign-in-default-organization".into()),
        )
    }

    /// Предлагает перейти к регистрации, если сервер сообщил адрес страницы.
    fn registration_action(
        &self,
        palette: Palette,
        language: Language,
        cx: &Context<Self>,
    ) -> Option<Stateful<Div>> {
        if let (Step::Credentials, Registration::Available(url)) = (&self.step, &self.registration)
        {
            let target = cx.weak_entity();
            let url = url.clone();
            return Some(
                Button::new("sign-in-register", language.tr("auth.register"))
                    .render(palette, None, move |_, app| {
                        let _ = target.update(app, |view, cx| {
                            if matches!(
                                (&view.step, &view.registration),
                                (Step::Credentials, Registration::Available(current)) if current == &url
                            ) {
                                cx.open_url(&url);
                            }
                        });
                    })
                    .debug_selector(|| "sign-in-register".into()),
            );
        }
        None
    }

    /// Рисует подтверждение и возврат с общей механикой клавиатуры GPUI.
    fn actions(
        &self,
        caption: &'static str,
        palette: Palette,
        language: Language,
        cx: &Context<Self>,
    ) -> Div {
        let target = cx.weak_entity();
        let back_target = target.clone();
        let mut submit = Button::new("sign-in-submit", caption);
        submit.appearance = ButtonAppearance::Primary;
        submit.disabled = !self.can_submit(cx);
        let recovery = matches!(self.purpose, Purpose::Recovery { .. });
        let modal = matches!(self.purpose, Purpose::Recovery { dialog: true, .. });
        let can_go_back = matches!(self.purpose, Purpose::AddAccount)
            || if recovery {
                matches!(self.step, Step::Otp)
            } else {
                !matches!(self.step, Step::Server)
            };
        let mut back = Button::new("sign-in-back", language.tr("common.back"));
        let cancel_target = back_target.clone();
        back.appearance = ButtonAppearance::Ghost;
        back.disabled = self.recovery_is_committing()
            || (matches!(self.step, Step::Project { .. }) && self.request.is_some());
        let mut cancel = Button::new("sign-in-cancel-recovery", language.tr("common.cancel"));
        cancel.appearance = ButtonAppearance::Ghost;
        cancel.disabled = self.recovery_is_committing();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .children(self.default_organization_action(palette, language, cx))
            .child(
                submit
                    .render(palette, None, move |_, app| {
                        let _ = target.update(app, SignIn::submit);
                    })
                    .debug_selector(|| "sign-in-submit".into()),
            )
            .children(self.registration_action(palette, language, cx))
            .when(can_go_back, |actions| {
                actions.child(
                    back.render(palette, None, move |_, app| {
                        let _ = back_target.update(app, SignIn::back);
                    })
                    .debug_selector(|| "sign-in-back".into()),
                )
            })
            .when(modal, |actions| {
                actions.child(
                    cancel
                        .render(palette, None, move |_, app| {
                            let _ = cancel_target.update(app, SignIn::cancel_recovery);
                        })
                        .debug_selector(|| "sign-in-cancel-recovery".into()),
                )
            })
    }

    /// Показывает ошибку рядом с полями и использует подсказку для прежнего проекта при восстановлении.
    fn issue_view(&self, palette: Palette, language: Language) -> Option<Stateful<Div>> {
        self.issue.map(|issue| {
            let message = if matches!(self.purpose, Purpose::Recovery { .. })
                && issue == LoginError::UnknownProject
            {
                language.tr("desktop.auth.recoveryProjectUnavailable")
            } else {
                error_message(issue, language)
            };
            label(palette, TextRole::Body, message)
                .id("sign-in-error")
                .debug_selector(|| "sign-in-error".into())
                .p_2()
                .rounded(px(8.))
                .border_1()
                .border_color(palette.danger)
                .text_color(palette.danger)
        })
    }
}

impl Render for SignIn {
    /// Центрирует форму в окне и оставляет прокрутку для тесного размера.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.focus_current_step(window, cx);
        self.keep_project_in_view(window);
        let palette = Palette::for_window(window, cx);
        let language = self.language(cx);
        self.login.update(cx, |input, cx| {
            input.set_placeholder(language.tr("desktop.auth.loginPlaceholder"), cx);
        });
        self.password.update(cx, |input, cx| {
            input.set_placeholder(language.tr("desktop.auth.passwordPlaceholder"), cx);
        });
        let (hint, submit) = self.copy(language);
        let title = language.tr(match self.purpose {
            Purpose::First => "desktop.auth.title",
            Purpose::AddAccount => "desktop.auth.addAccount",
            Purpose::Recovery { .. } => "desktop.auth.recover",
        });
        let root = div()
            .id("workspace-sign-in")
            .debug_selector(|| "workspace-sign-in".into())
            .key_context(KEY_CONTEXT)
            .on_action(cx.listener(|view, _: &Back, _, cx| {
                view.back(cx);
                cx.stop_propagation();
            }));
        let hint = label(palette, TextRole::Body, hint).text_color(palette.text_secondary);
        let in_progress = !matches!(self.step, Step::Finished);
        let fields = in_progress.then(|| self.fields(palette, language, cx));
        let issue = self.issue_view(palette, language);
        let actions = in_progress.then(|| self.actions(submit, palette, language, cx));

        if matches!(self.purpose, Purpose::Recovery { dialog: true, .. }) {
            return root.child(dialog_card(
                "session-recovery-dialog",
                title,
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(hint)
                    .children(fields)
                    .children(issue),
                div().w_full().children(actions),
                palette,
                window,
            ));
        }

        let viewport_height = window.viewport_size().height;
        let min_height = if matches!(self.purpose, Purpose::Recovery { .. }) {
            let header_height = WindowHeader::height(window, cx).unwrap_or_default();
            (viewport_height - px(super::ui::TopBar::HEIGHT) - header_height).max(px(0.))
        } else {
            viewport_height
        };
        root.size_full()
            .min_h_0()
            .overflow_x_hidden()
            .overflow_y_scroll()
            .child(
                div()
                    .w_full()
                    // В прокручиваемом слое процентная высота не даёт места для центрирования.
                    .min_h(min_height)
                    .p_4()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("sign-in-form")
                            .debug_selector(|| "sign-in-form".into())
                            .w_full()
                            .max_w(px(448.))
                            .flex_none()
                            .flex()
                            .flex_col()
                            .gap_6()
                            .child(
                                div()
                                    .text_center()
                                    .child(
                                        label(palette, TextRole::Heading, title)
                                            .text_size(px(20.))
                                            .line_height(px(28.)),
                                    )
                                    .child(hint),
                            )
                            .children(fields)
                            .children(issue)
                            .children(actions),
                    ),
            )
    }
}

/// Помещает видимую подпись над полем или списком внутри формы входа.
fn form_field(palette: Palette, caption: &'static str, control: impl IntoElement) -> Div {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(label(palette, TextRole::Label, caption))
        .child(control)
}

/// Переводит категории ошибок в локальные подсказки без подробностей ответа IAM.
fn error_message(error: LoginError, language: Language) -> &'static str {
    language.tr(match error {
        LoginError::InvalidServer => "auth.invalidServerUrl",
        LoginError::OtpRequired => "desktop.auth.otpRequired",
        LoginError::InvalidOtp => "auth.invalidOtp",
        LoginError::InvalidCredentials => "auth.invalidLogin",
        LoginError::TemporarilyUnavailable => "desktop.auth.temporarilyUnavailable",
        LoginError::AttemptUnavailable => "desktop.auth.attemptUnavailable",
        LoginError::UnknownProject => "desktop.auth.unknownProject",
        LoginError::RecoveryOwnerMismatch => "desktop.auth.recoveryDifferentUser",
        LoginError::NoProjects => "auth.noProjectsAvailable",
        LoginError::InvalidResponse => "app.invalidResponse",
        LoginError::Storage => "desktop.auth.storageError",
        LoginError::Busy => "desktop.auth.busy",
        LoginError::Stopped => "desktop.auth.stopped",
    })
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests;

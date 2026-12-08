//! Показывает одну страницу внешних подключений Zulip в профиле Workspace.
//! Управляет чтением, обновлением по журналу и состояниями страницы.

use std::time::{Duration, Instant};

use gpui::{
    Context, Div, Entity, FocusHandle, ScrollHandle, Stateful, Subscription, Task, WeakEntity,
    Window, div, point, prelude::*, px,
};
use uuid::Uuid;
use workspace_core::{
    auth::AuthError,
    messenger::external_accounts::{
        ExternalAccount, ExternalAccountStatus, ExternalAccountsError, ExternalAccountsPage,
    },
    runtime::SourceError,
};

use crate::gpui_client::{
    contracts::AccountSession,
    preferences::{Language, Preferences},
    right_panel::{PanelKey, RightPanel},
    runtime::{RequestError, RuntimeClient},
    ui::{Button, Palette, TextRole, label},
};

mod connect;

use connect::ConnectDialog;

const UPDATE_DELAY: Duration = Duration::from_millis(250);
const SUBSCRIPTION_RETRY_DELAYS: [Duration; 2] =
    [Duration::from_millis(250), Duration::from_millis(500)];

type PageResponse = Result<(Option<Uuid>, ExternalAccountsPage), ExternalAccountsError>;

/// Подтверждённая страница и маркер, по которому её можно перечитать.
struct Page {
    marker: Option<Uuid>, // Маркер запроса. Для первой страницы он отсутствует.
    snapshot: ExternalAccountsPage, // Проверенные записи и маркер следующей страницы.
}

/// Безопасные подписи ошибки чтения, которые можно показать пользователю.
#[derive(Clone, Copy)]
enum Problem {
    Temporary,          // Связь или ответ временно недоступны.
    SessionUnavailable, // Поколение или активность входа нужно подтвердить заново.
    SignIn,             // Сессия больше не даёт прочитать данные.
    Forbidden,          // Нет серверного права читать подключения.
    Unsupported,        // Сервер ещё не поддерживает чтение списка.
}

impl Problem {
    /// Переводит ошибки фонового запроса и сервера в доступные пользователю состояния.
    fn from_read_error(error: ExternalAccountsError) -> Self {
        match error {
            ExternalAccountsError::Unsupported => Self::Unsupported,
            ExternalAccountsError::Auth(AuthError::SessionUnavailable) => Self::SessionUnavailable,
            ExternalAccountsError::Source(SourceError::Forbidden) => Self::Forbidden,
            ExternalAccountsError::Source(SourceError::Unauthorized)
            | ExternalAccountsError::Auth(
                AuthError::ReauthenticationRequired | AuthError::LogoutPending,
            ) => Self::SignIn,
            _ => Self::Temporary,
        }
    }

    /// Показывает, можно ли оставить последнюю страницу во время сбоя.
    fn can_show_previous(self) -> bool {
        matches!(self, Self::Temporary)
    }

    /// Обновляет список после восстановления временно недоступной сессии.
    fn can_refresh_automatically(self) -> bool {
        matches!(self, Self::Temporary | Self::SessionUnavailable)
    }

    /// Подбирает подпись с учётом того, видны ли предыдущие данные.
    fn message(self, previous: bool) -> &'static str {
        match self {
            Self::Temporary if previous => "desktop.externalAccounts.stale",
            Self::Temporary | Self::SessionUnavailable => "desktop.externalAccounts.unavailable",
            Self::SignIn => "desktop.externalAccounts.signIn",
            Self::Forbidden => "desktop.externalAccounts.forbidden",
            Self::Unsupported => "desktop.externalAccounts.unsupported",
        }
    }
}

/// Страница профиля. Запрос и подписка живут, пока правая панель показывает этот экран.
pub(in crate::gpui_client::client) struct ExternalAccounts {
    session: AccountSession,      // Вход и поколение, для которых открыт профиль.
    runtime: RuntimeClient,       // Ограниченная очередь чтения и записи через Core.
    host: WeakEntity<RightPanel>, // Слой диалога исходной страницы.
    pilot: bool,                  // Показывает добавление в отдельном тестовом профиле.
    connect: FocusHandle,         // Кнопка открытия формы и фокус возврата.
    saved_connection: bool,       // Последнюю команду записи принял Workspace.
    page: Option<Page>,           // Последняя подтверждённая страница этого входа.
    failure: Option<(Problem, Option<Uuid>)>, // Причина и маркер запроса, который можно повторить.
    anchor_reset: bool,           // Сервер отклонил маркер, получена первая страница.
    visible: bool,                // Правая панель показывает эту страницу.
    subscribing: bool, // Сначала регистрируем подписку, чтобы не потерять событие между ней и GET.
    listener: Option<Task<()>>, // Сигнал Workspace может объединять много изменений.
    request: Option<Task<()>>, // Текущий GET. У страницы может быть один запрос.
    check_again: bool, // Сигнал пришёл во время GET, после ответа нужна ещё одна сверка.
    last_read_started: Option<Instant>, // Начало чтения задаёт нижнюю границу для следующей автосверки.
    refresh: FocusHandle,               // Фокус ручного обновления.
    next: FocusHandle,                  // Фокус перехода на следующую страницу.
    first: FocusHandle,                 // Фокус перехода на первую страницу.
    retry: FocusHandle,                 // Фокус повтора после временного сбоя.
    scroll: ScrollHandle,               // Положение списка при автоматическом обновлении.
    _visibility: Subscription, // Следит и за закрытием экрана, и за скрытием панели аватаром.
}

impl ExternalAccounts {
    /// Создаёт содержимое панели. Загрузку начнёт уведомление о её показе.
    pub(super) fn new(
        host: Entity<RightPanel>,
        key: PanelKey,
        session: AccountSession,
        runtime: RuntimeClient,
        pilot: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let visibility = cx.observe(&host, move |page, host, cx| {
            let host = host.read(cx);
            page.set_visible(host.is_active(&key) && !host.has_modal(), cx);
        });
        Self {
            session,
            runtime,
            host: host.downgrade(),
            pilot,
            connect: cx.focus_handle(),
            saved_connection: false,
            page: None,
            failure: None,
            anchor_reset: false,
            visible: false,
            subscribing: false,
            listener: None,
            request: None,
            check_again: false,
            last_read_started: None,
            refresh: cx.focus_handle(),
            next: cx.focus_handle(),
            first: cx.focus_handle(),
            retry: cx.focus_handle(),
            scroll: ScrollHandle::new(),
            _visibility: visibility,
        }
    }

    /// Разрешает запись после подтверждённого чтения для текущего входа.
    fn can_connect(&self) -> bool {
        self.pilot && self.visible && self.page.is_some() && self.failure.is_none()
    }

    /// Открывает добавление над этой панелью и привязывает его к исходному входу.
    fn open_connect(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_connect() {
            return;
        }
        let session = self.session.clone();
        let runtime = self.runtime.clone();
        let scope = session.clone();
        let panel = self.host.clone();
        let page = cx.weak_entity();
        self.saved_connection = false;
        let _ = self.host.update(cx, |host, cx| {
            host.open_modal(&scope, self.connect.clone(), window, cx, |region, cx| {
                cx.new(|cx| ConnectDialog::new(panel, page, session, runtime, region, cx))
            });
        });
        cx.notify();
    }

    /// Показывает подтверждение Workspace после закрытия диалога исходного входа.
    fn connection_saved(&mut self, cx: &mut Context<Self>) {
        self.saved_connection = true;
        cx.notify();
    }

    /// Рисует действие подключения для пилотного профиля.
    fn connect_button(
        &self,
        language: Language,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let view = cx.weak_entity();
        let mut button = Button::new(
            "profile-external-accounts-connect",
            language.tr("desktop.externalAccounts.connectService"),
        );
        button.disabled = !self.can_connect();
        button
            .render(palette, Some(&self.connect), move |window, app| {
                let _ = view.update(app, |view, cx| view.open_connect(window, cx));
            })
            .debug_selector(|| "profile-external-accounts-connect".into())
    }

    /// Показывает тесту состояние кнопки добавления после чтения списка.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client::client) fn tested_can_connect(&self) -> bool {
        self.can_connect()
    }

    /// Проверяет, что диалог прочитал незавершённую попытку и готов её сверить.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client::client) fn tested_zulip_unknown(&self, app: &gpui::App) -> bool {
        self.host
            .upgrade()
            .and_then(|host| host.read(app).tested_modal_view::<ConnectDialog>())
            .is_some_and(|view| view.read(app).tested_unknown_ready())
    }

    /// Возвращает актуальные строки готовой страницы для проверки без кэша селекторов GPUI.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client::client) fn tested_idle_rows(&self) -> Option<Vec<Uuid>> {
        (!self.subscribing && self.request.is_none()).then(|| {
            self.page
                .iter()
                .flat_map(|page| page.snapshot.accounts.iter().map(|account| account.id))
                .collect()
        })
    }

    /// При скрытии отменяет чтение и отпускает подписку. При возвращении сверяет видимую страницу.
    fn set_visible(&mut self, visible: bool, cx: &mut Context<Self>) {
        if self.visible == visible {
            return;
        }
        self.visible = visible;
        if !visible {
            self.listener = None;
            self.request = None;
            self.check_again = false;
            self.subscribing = false;
            return;
        }

        self.subscribe(self.marker(), cx);
    }

    /// Пробует подписаться на текущий вход перед чтением его страницы.
    fn subscribe(&mut self, marker: Option<Uuid>, cx: &mut Context<Self>) {
        self.subscribing = true;
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        self.listener = Some(cx.spawn(async move |view, cx| {
            let mut delays = SUBSCRIPTION_RETRY_DELAYS.into_iter();
            let updates = loop {
                let owner = session.owner.clone();
                let generation = session.generation;
                let result = runtime
                    .request(move |services| async move {
                        services
                            .sync
                            .subscribe_external_accounts(&owner, generation)
                    })
                    .await;
                match result {
                    Err(RequestError::Busy) if let Some(delay) = delays.next() => {
                        cx.background_executor().timer(delay).await;
                    }
                    result => break result.ok().and_then(Result::ok),
                }
            };
            let listening = updates.is_some();
            if view
                .update(cx, |page, cx| {
                    page.subscription_finished(marker, listening, cx)
                })
                .is_err()
            {
                return;
            }

            // Один таймер поглощает все изменения до следующей сверки.
            if let Some(mut updates) = updates {
                while updates.changed().await.is_ok() {
                    cx.background_executor().timer(UPDATE_DELAY).await;
                    if updates.has_changed().is_err() {
                        break;
                    }
                    updates.mark_unchanged();
                    if view.update(cx, Self::invalidate).is_err() {
                        return;
                    }
                }
                let _ = view.update(cx, Self::subscription_closed);
            }
        }));
    }

    /// При отказе подписки продолжает разовое чтение, а кнопка повтора восстановит её.
    fn subscription_finished(
        &mut self,
        marker: Option<Uuid>,
        listening: bool,
        cx: &mut Context<Self>,
    ) {
        self.subscribing = false;
        if !listening {
            self.listener = None;
        }
        self.load(marker, false, cx);
    }

    /// Сразу убирает снимок, если Core отозвал подписку старого входа.
    fn subscription_closed(&mut self, cx: &mut Context<Self>) {
        self.listener = None;
        self.request = None;
        self.page = None;
        self.check_again = false;
        self.failure = Some((Problem::SignIn, None));
        cx.notify();
    }

    /// При ручном чтении восстанавливает подписку, если первоначально очередь была занята.
    fn read_manually(&mut self, marker: Option<Uuid>, cx: &mut Context<Self>) {
        if self.visible && self.listener.is_none() && self.request.is_none() {
            self.subscribe(marker, cx);
            cx.notify();
        } else {
            self.load(marker, false, cx);
        }
    }

    /// Берёт маркер текущего снимка, чтобы обновление не меняло страницу.
    fn marker(&self) -> Option<Uuid> {
        self.page.as_ref().and_then(|page| page.marker)
    }

    /// Объединяет изменения, поступившие после отправки текущего запроса.
    fn invalidate(&mut self, cx: &mut Context<Self>) {
        if self
            .failure
            .is_some_and(|(problem, _)| !problem.can_refresh_automatically())
        {
            return;
        }
        if self.request.is_some() {
            self.check_again = true;
        } else {
            self.load(self.marker(), true, cx);
        }
    }

    /// Запрашивает одну страницу. Ошибка закреплённого маркера допускает один запрос первой.
    fn load(&mut self, marker: Option<Uuid>, automatic: bool, cx: &mut Context<Self>) {
        if !self.visible || self.subscribing || self.request.is_some() {
            return;
        }
        self.failure = None;
        self.anchor_reset = false;
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        let operation = Uuid::new_v4();
        let delay = match (automatic, self.last_read_started) {
            (true, Some(started)) => {
                UPDATE_DELAY.saturating_sub(cx.background_executor().now() - started)
            }
            _ => Duration::ZERO,
        };
        self.request = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(delay).await;
            let mut retry_busy = automatic;
            let result = loop {
                if view
                    .update(cx, |page, cx| {
                        // Изменения, пришедшие до отправки, покрывает предстоящий GET.
                        page.check_again = false;
                        page.last_read_started = Some(cx.background_executor().now());
                    })
                    .is_err()
                {
                    return;
                }
                log::debug!("event=workspace_external_accounts_requested op_id={operation}");
                let session = session.clone();
                let result = runtime
                    .request(move |services| async move {
                        let read = |marker| {
                            services.messenger.external_accounts_page(
                                &services.auth,
                                &session.owner,
                                session.generation,
                                marker,
                            )
                        };
                        let snapshot = read(marker).await;
                        if marker.is_some()
                            && matches!(snapshot, Err(ExternalAccountsError::Status(400)))
                        {
                            // Повторяем без маркера только после отказа принять параметры страницы.
                            return read(None).await.map(|page| (None, page));
                        }
                        snapshot.map(|page| (marker, page))
                    })
                    .await;
                if !retry_busy || !matches!(result, Err(RequestError::Busy)) {
                    break result;
                }
                // Переполненная очередь не отправила GET. Даём ей освободиться перед одним повтором.
                retry_busy = false;
                cx.background_executor().timer(UPDATE_DELAY).await;
            };
            let _ = view.update(cx, |page, cx| page.finish(marker, operation, result, cx));
        }));
        cx.notify();
    }

    /// Сверяет владельца ответа, заменяет видимый снимок и при необходимости повторяет чтение.
    fn finish(
        &mut self,
        requested: Option<Uuid>,
        operation: Uuid,
        result: Result<PageResponse, RequestError>,
        cx: &mut Context<Self>,
    ) {
        self.request = None;
        match result {
            Ok(Ok((marker, snapshot)))
                if snapshot.owner == self.session.owner
                    && snapshot.generation == self.session.generation =>
            {
                if self.marker() != marker {
                    self.scroll.set_offset(point(px(0.), px(0.)));
                }
                log::debug!(
                    "event=workspace_external_accounts_loaded op_id={operation} count={}",
                    snapshot.accounts.len(),
                );
                self.anchor_reset = requested.is_some() && marker.is_none();
                self.page = Some(Page { marker, snapshot });
            }
            result => {
                let problem = match result {
                    Ok(Err(error)) => Problem::from_read_error(error),
                    Ok(Ok(_)) => Problem::SignIn,
                    Err(_) => Problem::Temporary,
                };
                log::debug!("event=workspace_external_accounts_unavailable op_id={operation}");
                if !problem.can_show_previous() {
                    self.page = None;
                }
                if !problem.can_refresh_automatically() {
                    self.check_again = false;
                }
                self.failure = Some((problem, requested));
            }
        }
        if std::mem::take(&mut self.check_again) {
            self.load(self.marker(), true, cx);
        }
        cx.notify();
    }

    /// Рисует действие со штатным фокусом и блокирует повторные клики во время запроса.
    fn control(
        &self,
        id: &'static str,
        text: &'static str,
        focus: &FocusHandle,
        marker: Option<Uuid>,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Stateful<Div> {
        let mut button = Button::new(id, text);
        button.disabled = self.subscribing || self.request.is_some();
        let view = cx.weak_entity();
        button
            .render(palette, Some(focus), move |_, app| {
                let _ = view.update(app, |page, cx| page.read_manually(marker, cx));
            })
            .debug_selector(move || id.into())
    }
}

impl Render for ExternalAccounts {
    /// Показывает состояния списка и действия только для текущего входа.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let language = Preferences::read_for(cx, &self.session.owner).language;
        let palette = Palette::for_window(window, cx);
        let accounts = self
            .page
            .as_ref()
            .map(|page| page.snapshot.accounts.as_slice())
            .unwrap_or_default();
        let next = self
            .page
            .as_ref()
            .and_then(|page| page.snapshot.next_page_marker);

        div()
            .id("profile-external-accounts-page")
            .debug_selector(|| "profile-external-accounts-page".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .gap_3()
            .p_4()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .when(self.pilot, |actions| {
                        actions.child(self.connect_button(language, palette, cx))
                    })
                    .child(if let Some((_, marker)) = self.failure {
                        self.control(
                            "profile-external-accounts-retry",
                            language.tr("desktop.externalAccounts.retry"),
                            &self.retry,
                            marker,
                            palette,
                            cx,
                        )
                    } else {
                        self.control(
                            "profile-external-accounts-refresh",
                            language.tr("desktop.externalAccounts.refresh"),
                            &self.refresh,
                            self.marker(),
                            palette,
                            cx,
                        )
                    }),
            )
            .when(self.saved_connection, |body| {
                body.child(
                    label(
                        palette,
                        TextRole::Body,
                        language.tr("desktop.externalAccounts.connectAccepted"),
                    )
                    .debug_selector(|| "profile-external-accounts-connect-accepted".into()),
                )
            })
            .children(self.failure.map(|(problem, _)| {
                label(
                    palette,
                    TextRole::Body,
                    language.tr(problem.message(self.page.is_some())),
                )
                .text_color(palette.danger)
                .debug_selector(move || problem.message(false).into())
            }))
            .when(self.anchor_reset, |body| {
                body.child(label(
                    palette,
                    TextRole::Caption,
                    language.tr("desktop.externalAccounts.anchorReset"),
                ))
            })
            .when(self.page.is_none() && self.failure.is_none(), |body| {
                body.child(label(
                    palette,
                    TextRole::Body,
                    language.tr("desktop.externalAccounts.loading"),
                ))
            })
            .when(self.page.is_some() && accounts.is_empty(), |body| {
                let empty = if self.marker().is_none() {
                    "desktop.externalAccounts.emptyFirst"
                } else {
                    "desktop.externalAccounts.empty"
                };
                body.child(
                    label(palette, TextRole::Body, language.tr(empty))
                        .debug_selector(|| "profile-external-accounts-empty".into()),
                )
            })
            .child(
                div()
                    .id("profile-external-accounts-list")
                    .min_h_0()
                    .flex_1()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .children(
                        accounts
                            .iter()
                            .map(|account| account_row(account, palette, language)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .children(self.marker().map(|_| {
                        self.control(
                            "profile-external-accounts-first",
                            language.tr("desktop.externalAccounts.first"),
                            &self.first,
                            None,
                            palette,
                            cx,
                        )
                    }))
                    .children(next.map(|marker| {
                        self.control(
                            "profile-external-accounts-next",
                            language.tr("desktop.externalAccounts.next"),
                            &self.next,
                            Some(marker),
                            palette,
                            cx,
                        )
                    })),
            )
    }
}

/// Показывает только проверенный адрес сайта и состояние подключения из Core.
fn account_row(account: &ExternalAccount, palette: Palette, language: Language) -> Div {
    let status = if account.disabled {
        "desktop.externalAccounts.disabled"
    } else {
        match account.status {
            ExternalAccountStatus::New => "desktop.externalAccounts.new",
            ExternalAccountStatus::Syncing => "desktop.externalAccounts.syncing",
            ExternalAccountStatus::Active => "desktop.externalAccounts.active",
            ExternalAccountStatus::Error => "desktop.externalAccounts.error",
        }
    };
    let id = format!("profile-external-account-{}", account.id);
    div()
        .debug_selector(move || id)
        .flex()
        .flex_col()
        .gap_1()
        .px_3()
        .py_2()
        .border_b_1()
        .border_color(palette.border)
        .child(label(
            palette,
            TextRole::Body,
            language.tr("desktop.externalAccounts.provider"),
        ))
        .children(account.origin.as_ref().map(|origin| {
            label(palette, TextRole::Caption, origin.as_str().to_owned())
                .text_color(palette.text_secondary)
                .truncate()
        }))
        .child(
            label(palette, TextRole::Caption, language.tr(status))
                .text_color(palette.text_secondary)
                .debug_selector(move || status.into()),
        )
}

//! Показывает безопасный список подключённых аккаунтов Zulip.
//! Страница читает все страницы Core, затем отображает загрузку, ошибку, пустой результат или строки аккаунтов.

use gpui::{Context, Div, FocusHandle, Window, div, prelude::*};
use workspace_core::messenger::external_accounts::{ExternalAccount, ExternalAccountStatus};

use crate::gpui_client::{
    contracts::AccountSession,
    preferences::Preferences,
    runtime::RuntimeClient,
    ui::{Button, ButtonAppearance, Palette, TextRole, label},
};

/// Состояние чтения внешних подключений для открытого профиля.
pub(super) struct ExternalAccounts {
    runtime: RuntimeClient,  // Фоновая очередь с доступом к авторизации и Core.
    session: AccountSession, // Вход, которому принадлежат запросы этой страницы.
    focus: FocusHandle,      // Фокус кнопки повтора чтения.
    state: LoadState,        // Результат последнего чтения.
}

/// Результат загрузки списка без секретных данных сервера.
enum LoadState {
    Loading,                     // Страницы ещё загружаются.
    Ready(Vec<ExternalAccount>), // Все подключённые аккаунты текущего владельца.
    Failed(bool), // Не удалось прочитать список; значение показывает неподдерживаемый маршрут.
}

impl ExternalAccounts {
    /// Создаёт страницу и сразу читает подключённые аккаунты текущего входа.
    pub(super) fn new(
        runtime: RuntimeClient,
        session: AccountSession,
        cx: &mut Context<Self>,
    ) -> Self {
        let page = Self {
            runtime,
            session,
            focus: cx.focus_handle().tab_stop(true),
            state: LoadState::Loading,
        };
        page.load(cx);
        page
    }

    /// Читает страницы по серверному маркеру, не показывая пользователю счётчик страниц.
    fn load(&self, cx: &Context<Self>) {
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        cx.spawn(async move |view, cx| {
            let result = runtime.request(move |services| async move {
                let mut marker = None;
                let mut accounts = Vec::new();
                loop {
                    let page = services.messenger.external_accounts_page(
                        &services.auth,
                        &session.owner,
                        session.generation,
                        marker,
                    ).await?;
                    accounts.extend(page.accounts);
                    marker = page.next_page_marker;
                    if marker.is_none() {
                        return Ok::<_, workspace_core::messenger::external_accounts::ExternalAccountsError>(accounts);
                    }
                }
            }).await;
            let _ = view.update(cx, |view, cx| {
                view.state = match result {
                    Ok(Ok(accounts)) => LoadState::Ready(accounts),
                    Ok(Err(error)) => LoadState::Failed(matches!(error, workspace_core::messenger::external_accounts::ExternalAccountsError::Unsupported)),
                    Err(_) => LoadState::Failed(false),
                };
                cx.notify();
            });
        }).detach();
    }

    /// Показывает состояние, origin и признак отключения без приватных полей API.
    fn account_row(
        account: &ExternalAccount,
        palette: Palette,
        language: crate::gpui_client::preferences::Language,
    ) -> Div {
        let status = match account.status {
            ExternalAccountStatus::New => language.tr("desktop.profile.zulipStatusNew"),
            ExternalAccountStatus::Syncing => language.tr("desktop.profile.zulipStatusSyncing"),
            ExternalAccountStatus::Active => language.tr("desktop.profile.zulipStatusActive"),
            ExternalAccountStatus::Error => language.tr("desktop.profile.zulipStatusError"),
        };
        div()
            .flex()
            .flex_col()
            .gap_1()
            .px_4()
            .py_3()
            .child(label(palette, TextRole::Label, "Zulip"))
            .when_some(account.origin.clone(), |row, origin| {
                row.child(label(palette, TextRole::Body, origin).text_color(palette.text_secondary))
            })
            .child(label(palette, TextRole::Body, status).text_color(palette.text_muted))
            .when(account.disabled, |row| {
                row.child(
                    label(
                        palette,
                        TextRole::Caption,
                        language.tr("desktop.profile.zulipDisabled"),
                    )
                    .text_color(palette.text_muted),
                )
            })
            .child(
                label(palette, TextRole::Caption, account.id.to_string())
                    .text_color(palette.text_muted),
            )
    }
}

impl Render for ExternalAccounts {
    /// Рисует загрузку, пустой результат, безопасную ошибку или подключения.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        let language = Preferences::read(cx).language;
        let content = match &self.state {
            LoadState::Loading => div().child(label(
                palette,
                TextRole::Body,
                language.tr("desktop.profile.externalAccountsLoading"),
            )),
            LoadState::Ready(accounts) if accounts.is_empty() => div().child(label(
                palette,
                TextRole::Body,
                language.tr("desktop.profile.externalAccountsEmpty"),
            )),
            LoadState::Ready(accounts) => div().flex().flex_col().children(
                accounts
                    .iter()
                    .map(|account| Self::account_row(account, palette, language)),
            ),
            LoadState::Failed(unsupported) => {
                let message = if *unsupported {
                    "desktop.profile.externalAccountsUnsupported"
                } else {
                    "desktop.profile.externalAccountsFailed"
                };
                let view = cx.weak_entity();
                let mut button = Button::new(
                    "profile-external-accounts-retry",
                    language.tr("common.retry"),
                );
                button.appearance = ButtonAppearance::Neutral;
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        label(palette, TextRole::Body, language.tr(message))
                            .text_color(palette.danger),
                    )
                    .child(button.render(palette, Some(&self.focus), move |_, app| {
                        let _ = view.update(app, |view, cx| {
                            view.state = LoadState::Loading;
                            view.load(cx);
                            cx.notify();
                        });
                    }))
            }
        };
        div()
            .id("profile-external-accounts-page")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(div().flex().flex_col().gap_3().py_5().child(content))
    }
}

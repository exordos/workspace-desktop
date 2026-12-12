//! Показывает подключения Zulip, открывает редактор и подтверждение отвязки.
//! Страница читает публичное состояние через Core и показывает результат записи.

use gpui::{Context, Div, FocusHandle, SharedString, WeakEntity, Window, div, prelude::*};
use uuid::Uuid;
use workspace_core::messenger::external_accounts::{
    ExternalAccount, ExternalAccountStatus, ExternalAccountsError,
};

use crate::gpui_client::{
    contracts::AccountSession,
    preferences::{Language, Preferences},
    right_panel::RightPanel,
    runtime::RuntimeClient,
    ui::{Button, ButtonAppearance, Palette, TextRole, label},
};

mod edit;
mod unlink;

use edit::Edit;
use unlink::Unlink;

/// Проверяет состояние живого подтверждения, даже когда GPUI хранит старые селекторы.
#[cfg(all(test, feature = "gpui-test"))]
pub(super) fn tested_unlink_dialog(
    host: &RightPanel,
    app: &gpui::App,
) -> Option<(bool, Option<&'static str>)> {
    let dialog = host.tested_modal_view::<Unlink>()?;
    Some(dialog.read(app).tested_state())
}

/// Состояние чтения внешних подключений для открытого профиля.
pub(super) struct ExternalAccounts {
    host: WeakEntity<RightPanel>, // Диалог закрывается вместе с областью текущего входа.
    runtime: RuntimeClient,       // Фоновая очередь с доступом к авторизации и Core.
    session: AccountSession,      // Вход, которому принадлежат запросы этой страницы.
    focus: FocusHandle,           // Фокус кнопки повтора чтения.
    state: LoadState,             // Результат последнего чтения.
    load_revision: u64,           // Номер последнего запроса списка.
    saving: bool,                 // Команда уже отправлена, даже если оверлей закрыли.
    notice: Option<(&'static str, &'static str)>, // Подпись результата записи и её метка в тестах.
}

/// Результат загрузки списка без секретных данных сервера.
enum LoadState {
    Loading,                // Страницы ещё загружаются.
    Ready(Vec<AccountRow>), // Все подключённые аккаунты текущего владельца.
    Failed(bool), // Не удалось прочитать список; значение показывает неподдерживаемый маршрут.
}

/// Публичное состояние подключения и фокус его действия.
struct AccountRow {
    account: ExternalAccount,  // Снимок, из которого берётся фактический UUID.
    focus: FocusHandle,        // Возвращает фокус к кнопке редактирования.
    unlink_focus: FocusHandle, // Возвращает фокус к кнопке отвязки.
}

impl ExternalAccounts {
    /// Возвращает уведомление страницы и признак загруженного пустого списка для UI-теста.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_notice_and_empty(&self) -> Option<(Option<&'static str>, bool)> {
        let LoadState::Ready(rows) = &self.state else {
            return None;
        };
        Some((self.notice.map(|(_, selector)| selector), rows.is_empty()))
    }

    /// Создаёт страницу и сразу читает подключённые аккаунты текущего входа.
    pub(super) fn new(
        host: WeakEntity<RightPanel>,
        runtime: RuntimeClient,
        session: AccountSession,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut page = Self {
            host,
            runtime,
            session,
            focus: cx.focus_handle().tab_stop(true),
            state: LoadState::Loading,
            load_revision: 0,
            saving: false,
            notice: None,
        };
        page.load(cx);
        page
    }

    /// Читает страницы по серверному маркеру, не показывая пользователю счётчик страниц.
    fn load(&mut self, cx: &Context<Self>) {
        self.load_revision = self.load_revision.wrapping_add(1);
        let revision = self.load_revision;
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        cx.spawn(async move |view, cx| {
            let result = runtime
                .request(move |services| async move {
                    let mut marker = None;
                    let mut accounts = Vec::new();
                    loop {
                        let page = services
                            .messenger
                            .external_accounts_page(
                                &services.auth,
                                &session.owner,
                                session.generation,
                                marker,
                            )
                            .await?;
                        accounts.extend(page.accounts);
                        marker = page.next_page_marker;
                        if marker.is_none() {
                            return Ok::<_, ExternalAccountsError>(accounts);
                        }
                    }
                })
                .await;
            let _ = view.update(cx, |view, cx| {
                // Ответ старого чтения может ещё содержать уже отвязанную запись.
                if view.load_revision != revision {
                    return;
                }
                view.state = match result {
                    Ok(Ok(accounts)) => LoadState::Ready(
                        accounts
                            .into_iter()
                            .map(|account| AccountRow {
                                account,
                                focus: cx.focus_handle().tab_stop(true),
                                unlink_focus: cx.focus_handle().tab_stop(true),
                            })
                            .collect(),
                    ),
                    Ok(Err(error)) => {
                        LoadState::Failed(matches!(error, ExternalAccountsError::Unsupported))
                    }
                    Err(_) => LoadState::Failed(false),
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Открывает форму только из строки существующего подключения текущего профиля.
    fn open_editor(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let LoadState::Ready(rows) = &self.state else {
            return;
        };
        let Some(row) = rows.iter().find(|row| row.account.id == id) else {
            return;
        };
        let account = row.account.clone();
        let opener = row.focus.clone();
        let page = cx.weak_entity();
        let host_handle = self.host.clone();
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        let _ = self.host.update(cx, |host, cx| {
            let mut editor = None;
            host.open_modal(&self.session, opener, window, cx, |_, cx| {
                let entity =
                    cx.new(|cx| Edit::new(page, host_handle, runtime, session, account, cx));
                editor = Some(entity.downgrade());
                entity
            });
            if let Some(editor) = editor {
                host.set_modal_dismiss(move |app| {
                    editor
                        .upgrade()
                        .is_none_or(|entity| !entity.read(app).saving())
                });
            }
        });
        self.notice = None;
        cx.notify();
    }

    /// Открывает подтверждение для существующей строки Zulip текущего профиля.
    fn open_unlink(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let LoadState::Ready(rows) = &self.state else {
            return;
        };
        let Some(row) = rows
            .iter()
            .find(|row| row.account.id == id && row.account.provider == "zulip")
        else {
            return;
        };
        let account = row.account.clone();
        let opener = row.unlink_focus.clone();
        let page = cx.weak_entity();
        let host_handle = self.host.clone();
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        let _ = self.host.update(cx, |host, cx| {
            let mut dialog = None;
            host.open_modal(&self.session, opener, window, cx, |_, cx| {
                let entity =
                    cx.new(|cx| Unlink::new(page, host_handle, runtime, session, account, cx));
                dialog = Some(entity.downgrade());
                entity
            });
            if let Some(dialog) = dialog {
                host.set_modal_dismiss(move |app| {
                    dialog
                        .upgrade()
                        .is_none_or(|entity| !entity.read(app).working())
                });
            }
        });
        self.notice = None;
        cx.notify();
    }

    /// Проверяет, принадлежит ли кнопка открытия диалога строке обновляемого списка.
    fn owns_row_focus(&self, opener: &FocusHandle) -> bool {
        let LoadState::Ready(rows) = &self.state else {
            return false;
        };
        rows.iter()
            .any(|row| row.focus == *opener || row.unlink_focus == *opener)
    }

    /// Обновляет список после отвязки и убирает кнопки старого снимка на время чтения.
    fn reload_after_unlink(&mut self, cx: &mut Context<Self>) {
        self.notice = Some(("desktop.profile.zulipUnlinked", "profile-zulip-unlinked"));
        self.state = LoadState::Loading;
        self.load(cx);
        cx.notify();
    }

    /// Показывает состояние и действия для фактической строки подключения.
    fn account_row(
        &self,
        row: &AccountRow,
        palette: Palette,
        language: Language,
        cx: &Context<Self>,
    ) -> Div {
        let account = &row.account;
        let selector: SharedString = format!("profile-zulip-edit-{}", account.id).into();
        let mut edit = Button::new(selector.clone(), language.tr("desktop.profile.zulipEdit"));
        edit.disabled = self.saving;
        let page = cx.weak_entity();
        let id = account.id;
        let edit = edit
            .render(palette, Some(&row.focus), move |window, app| {
                let _ = page.update(app, |view, cx| {
                    view.open_editor(id, window, cx);
                });
            })
            .debug_selector(move || selector.to_string());
        let page = cx.weak_entity();
        let unlink_selector: SharedString = format!("profile-zulip-unlink-{id}").into();
        let mut unlink = Button::new(
            unlink_selector.clone(),
            language.tr("desktop.profile.zulipUnlink"),
        );
        unlink.disabled = self.saving;
        let unlink = unlink
            .render(palette, Some(&row.unlink_focus), move |window, app| {
                let _ = page.update(app, |view, cx| view.open_unlink(id, window, cx));
            })
            .debug_selector(move || unlink_selector.to_string());
        let (status, status_selector) = match account.status {
            ExternalAccountStatus::New => {
                ("desktop.profile.zulipStatusNew", "profile-zulip-status-new")
            }
            ExternalAccountStatus::Syncing => (
                "desktop.profile.zulipStatusSyncing",
                "profile-zulip-status-syncing",
            ),
            ExternalAccountStatus::Active => (
                "desktop.profile.zulipStatusActive",
                "profile-zulip-status-active",
            ),
            ExternalAccountStatus::Error => (
                "desktop.profile.zulipStatusError",
                "profile-zulip-status-error",
            ),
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
            .child(
                label(palette, TextRole::Body, language.tr(status))
                    .text_color(palette.text_muted)
                    .debug_selector(move || status_selector.into()),
            )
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
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(edit)
                    .when(account.provider == "zulip", |actions| actions.child(unlink)),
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
                    .map(|row| self.account_row(row, palette, language, cx)),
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
            .debug_selector(|| "profile-external-accounts-page".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .py_5()
                    .children(self.notice.map(|(key, selector)| {
                        label(palette, TextRole::Body, language.tr(key))
                            .debug_selector(move || selector.into())
                    }))
                    .child(content),
            )
    }
}

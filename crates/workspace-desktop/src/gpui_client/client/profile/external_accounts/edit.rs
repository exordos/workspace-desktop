//! Форма обновления данных существующего подключения Zulip.
//! Ключ живёт в защищённом поле до отправки и затем только в запросе Core.

use gpui::{Context, Entity, FocusHandle, WeakEntity, Window, div, prelude::*, px};
use workspace_core::{
    auth::AuthError,
    messenger::external_accounts::{ExternalAccount, ZulipCredentials, ZulipUpdateError},
};

use super::ExternalAccounts;
use crate::gpui_client::{
    contracts::AccountSession,
    preferences::Preferences,
    right_panel::RightPanel,
    runtime::{RequestError, RuntimeClient},
    ui::{
        Button, ButtonAppearance, Palette, TextInput, TextInputChanged, TextInputSubmitted,
        TextRole, label,
    },
};

/// Привязывает каждое поле к стабильному ID, подписи и режиму маскировки.
const FIELDS: [(&str, &str, bool); 3] = [
    (
        "profile-zulip-server-url",
        "desktop.profile.zulipServerUrl",
        false,
    ),
    ("profile-zulip-email", "common.email", false),
    ("profile-zulip-api-key", "desktop.profile.zulipApiKey", true),
];

/// Данные и управление диалогом для выбранного подключения текущего входа.
pub(super) struct Edit {
    page: WeakEntity<ExternalAccounts>, // Страница, которая покажет публичный результат.
    host: WeakEntity<RightPanel>,       // Оверлей, который возвращает фокус к строке.
    runtime: RuntimeClient,             // Очередь команд с доступом к Core.
    session: AccountSession,            // Вход, из которого открыли форму.
    account: ExternalAccount,           // Публичный снимок выбранного подключения.
    inputs: [Entity<TextInput>; 3],     // Адрес, email и новый ключ API.
    save: FocusHandle,                  // Клавиатурный фокус сохранения.
    cancel: FocusHandle,                // Клавиатурный фокус отмены.
    saving: bool,                       // Запись уже вызвана и ждёт результат.
    first_frame: bool,                  // Ставит фокус в первое поле один раз.
    notice: Option<Notice>,             // Безопасная подпись ошибки формы.
}

/// Ключ локализации и метка видимого результата для UI-проверок.
type Notice = (&'static str, &'static str);

const INVALID: Notice = ("desktop.profile.zulipInvalid", "profile-zulip-invalid");
const REJECTED: Notice = ("desktop.profile.zulipRejected", "profile-zulip-rejected");
const FORBIDDEN: Notice = ("desktop.profile.zulipForbidden", "profile-zulip-forbidden");
const NOT_FOUND: Notice = ("desktop.profile.zulipNotFound", "profile-zulip-not-found");
const UNKNOWN: Notice = (
    "desktop.profile.zulipOutcomeUnknown",
    "profile-zulip-outcome-unknown",
);
const STATUS_UNAVAILABLE: Notice = (
    "desktop.profile.zulipStatusUnavailable",
    "profile-zulip-status-unavailable",
);
const ALREADY_UPDATING: Notice = (
    "desktop.profile.zulipAlreadyUpdating",
    "profile-zulip-already-updating",
);
const SAVED: Notice = ("desktop.profile.zulipSaved", "profile-zulip-saved");

impl Edit {
    /// Заполняет только публичные данные, а поле нового ключа оставляет пустым.
    pub(super) fn new(
        page: WeakEntity<ExternalAccounts>,
        host: WeakEntity<RightPanel>,
        runtime: RuntimeClient,
        session: AccountSession,
        account: ExternalAccount,
        cx: &mut Context<Self>,
    ) -> Self {
        let inputs = FIELDS.map(|(id, _, masked)| cx.new(|cx| TextInput::new(id, "", masked, cx)));
        for (input, value) in inputs.iter().zip([account.server_url(), account.email()]) {
            if let Some(value) = value {
                input.update(cx, |input, cx| input.set_text(value, cx));
            }
        }
        for input in &inputs {
            cx.subscribe(input, |_, _, _: &TextInputChanged, cx| cx.notify())
                .detach();
        }
        Self {
            page,
            host,
            runtime,
            session,
            account,
            inputs,
            save: cx.focus_handle().tab_stop(true),
            cancel: cx.focus_handle().tab_stop(true),
            saving: false,
            first_frame: true,
            notice: None,
        }
    }

    /// Показывает, можно ли закрыть форму обычной отменой.
    pub(super) fn saving(&self) -> bool {
        self.saving
    }

    /// Проверяет, что все три поля заполнены и запись ещё не запущена.
    fn can_save(&self, cx: &Context<Self>) -> bool {
        !self.saving
            && self
                .inputs
                .iter()
                .all(|input| !input.read(cx).text().trim().is_empty())
    }

    /// Отправляет поля выбранного подключения и очищает ключ перед сетевым вызовом.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_save(cx) {
            return;
        }
        let [server, email, key] = &self.inputs;
        let credentials = ZulipCredentials::new(
            server.read(cx).text(),
            email.read(cx).text(),
            key.read(cx).text(),
        );
        let Ok(credentials) = credentials else {
            self.notice = Some(INVALID);
            cx.notify();
            return;
        };
        let started = self
            .page
            .update(cx, |page, cx| {
                if page.saving {
                    return false;
                }
                page.saving = true;
                cx.notify();
                true
            })
            .unwrap_or(false);
        if !started {
            return;
        }
        self.saving = true;
        self.notice = None;
        key.update(cx, TextInput::clear);
        self.set_inputs_enabled(false, cx);
        cx.notify();

        let page = self.page.clone();
        let host = self.host.clone();
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        let account = self.account.clone();
        let modal_id = cx.entity_id();
        // Запись обрабатывается до результата, даже если аккаунт скрыли и диалог исчез.
        cx.spawn_in(window, async move |editor, cx| {
            let result = runtime
                .request(move |services| async move {
                    services
                        .messenger
                        .update_zulip_credentials(
                            &services.auth,
                            &session.owner,
                            session.generation,
                            &account,
                            credentials,
                        )
                        .await
                })
                .await;
            let _ = cx.update(|window, app| {
                let (notice, refreshed, reload) = match result {
                    Ok(Err(ZulipUpdateError::Auth(
                        AuthError::SessionUnavailable | AuthError::LogoutPending,
                    ))) => {
                        // Core отозвал вход. Поздний результат не относится к открытому профилю.
                        let _ = page.update(app, |page, cx| {
                            page.saving = false;
                            cx.notify();
                        });
                        let _ = host.update(app, |host, cx| {
                            if host.modal_has_entity(modal_id) {
                                host.close_modal(window, cx);
                            }
                        });
                        return;
                    }
                    Ok(Ok(account)) => (SAVED, Some(account), false),
                    Ok(Err(ZulipUpdateError::StatusUnavailable)) => {
                        (STATUS_UNAVAILABLE, None, true)
                    }
                    Ok(Err(ZulipUpdateError::OutcomeUnknown)) | Err(RequestError::Stopped) => {
                        (UNKNOWN, None, true)
                    }
                    Ok(Err(ZulipUpdateError::NotFound)) => (NOT_FOUND, None, true),
                    Ok(Err(ZulipUpdateError::AlreadyUpdating)) => (ALREADY_UPDATING, None, false),
                    Ok(Err(ZulipUpdateError::Forbidden)) => (FORBIDDEN, None, false),
                    Ok(Err(ZulipUpdateError::InvalidSettings)) => (INVALID, None, false),
                    _ => (REJECTED, None, false),
                };
                if refreshed.is_some() || reload || editor.upgrade().is_none() {
                    let _ = page.update(app, |page, cx| {
                        page.saving = false;
                        page.notice = Some(notice);
                        if let Some(account) = refreshed
                            && let Some(snapshot) = &mut page.page
                            && let Some(row) = snapshot
                                .rows
                                .iter_mut()
                                .find(|row| row.account.id == account.id)
                        {
                            row.account = account;
                        }
                        if reload {
                            page.reload_current(cx);
                        }
                        cx.notify();
                    });
                    let _ = host.update(app, |host, cx| {
                        if host.modal_has_entity(modal_id) {
                            host.close_modal(window, cx);
                        }
                    });
                } else {
                    let _ = page.update(app, |page, cx| {
                        page.saving = false;
                        cx.notify();
                    });
                    let _ = editor.update(app, |editor, cx| {
                        editor.saving = false;
                        editor.notice = Some(notice);
                        editor.set_inputs_enabled(true, cx);
                        editor.inputs[2].read(cx).focus(window);
                        cx.notify();
                    });
                }
            });
        })
        .detach();
    }

    /// Блокирует поля на время записи, сохраняя адрес и email для исправления ошибки.
    fn set_inputs_enabled(&self, enabled: bool, cx: &mut Context<Self>) {
        for input in &self.inputs {
            input.update(cx, |input, cx| input.set_enabled(enabled, cx));
        }
    }
}

impl Render for Edit {
    /// Рисует общий диалог с маскированным ключом и доступными действиями.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.first_frame) {
            self.inputs[0].read(cx).focus(window);
            cx.subscribe_in(
                &self.inputs[2],
                window,
                |editor, _, _: &TextInputSubmitted, window, cx| editor.submit(window, cx),
            )
            .detach();
        }
        let palette = Palette::for_window(window, cx);
        let language = Preferences::read(cx).language;
        let mut save = Button::new("profile-zulip-save", language.tr("common.save"));
        save.appearance = ButtonAppearance::Primary;
        save.disabled = !self.can_save(cx);
        let mut cancel = Button::new("profile-zulip-cancel", language.tr("common.cancel"));
        cancel.appearance = ButtonAppearance::Ghost;
        cancel.disabled = self.saving;
        let editor = cx.weak_entity();
        let host = self.host.clone();
        let modal_id = cx.entity_id();
        let current = self
            .account
            .server_url()
            .and_then(|url| reqwest::Url::parse(url).ok());
        let next = reqwest::Url::parse(self.inputs[0].read(cx).text().trim()).ok();
        let server_changed = current.zip(next).is_some_and(|(current, next)| {
            next.scheme() == "https" && current.host_str() != next.host_str()
        });

        div()
            .id("profile-zulip-dialog")
            .debug_selector(|| "profile-zulip-dialog".into())
            .w(px(448.).min((window.viewport_size().width - px(24.)).max(px(0.))))
            .max_h((window.viewport_size().height - px(24.)).max(px(0.)))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_3()
            .p_5()
            .rounded(px(10.))
            .border_1()
            .border_color(palette.border)
            .bg(palette.surface)
            .shadow_md()
            .child(label(
                palette,
                TextRole::Heading,
                language.tr("desktop.profile.zulipEdit"),
            ))
            .children(self.inputs.iter().zip(FIELDS).map(|(input, (_, key, _))| {
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(label(palette, TextRole::Label, language.tr(key)))
                    .child(input.clone())
            }))
            .when(server_changed, |dialog| {
                dialog.child(
                    label(
                        palette,
                        TextRole::Caption,
                        language.tr("desktop.profile.zulipServerChanged"),
                    )
                    .text_color(palette.text_muted),
                )
            })
            .children(self.saving.then(|| {
                label(
                    palette,
                    TextRole::Caption,
                    language.tr("desktop.profile.zulipSaving"),
                )
                .debug_selector(|| "profile-zulip-saving".into())
            }))
            .children(self.notice.map(|(key, selector)| {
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
                            .render(palette, Some(&self.cancel), move |window, app| {
                                let _ = host.update(app, |host, cx| {
                                    if host.modal_has_entity(modal_id) {
                                        host.close_modal(window, cx);
                                    }
                                });
                            })
                            .debug_selector(|| "profile-zulip-cancel".into()),
                    )
                    .child(
                        save.render(palette, Some(&self.save), move |window, app| {
                            let _ = editor.update(app, |editor, cx| editor.submit(window, cx));
                        })
                        .debug_selector(|| "profile-zulip-save".into()),
                    ),
            )
    }
}

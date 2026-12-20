//! Подтверждает отвязку существующего подключения Zulip.
//! При неизвестном результате сначала сверяет состояние через Core.

use gpui::{Context, FocusHandle, WeakEntity, Window, div, prelude::*, px};
use workspace_core::messenger::external_accounts::{
    ExternalAccount, ZulipUnlinkError, ZulipUnlinkOutcome,
};

use super::ExternalAccounts;
use crate::gpui_client::{
    contracts::AccountSession,
    preferences::Preferences,
    right_panel::RightPanel,
    runtime::{RequestError, RuntimeClient},
    ui::{Button, ButtonAppearance, Palette, TextRole, label},
};

/// Режим основной кнопки и запроса текущего диалога.
#[derive(Clone, Copy)]
enum Action {
    Inspect, // Читается признак незавершённой отвязки из Core.
    Unlink,  // Первый запрос после подтверждения пользователем.
    Check,   // Только чтение, пока результат записи неизвестен.
    Retry,   // Явная повторная попытка после отказа или сверки.
}

/// Ключ локализации и метка текста для UI-проверок.
type Notice = (&'static str, &'static str);

const UNKNOWN: Notice = (
    "desktop.profile.zulipUnlinkUnknown",
    "profile-zulip-unlink-unknown",
);
const LINKED: Notice = (
    "desktop.profile.zulipUnlinkStillLinked",
    "profile-zulip-unlink-still-linked",
);
const BUSY: Notice = (
    "desktop.profile.zulipUnlinkBusy",
    "profile-zulip-unlink-busy",
);
const FORBIDDEN: Notice = (
    "desktop.profile.zulipUnlinkForbidden",
    "profile-zulip-unlink-forbidden",
);
const FAILED: Notice = (
    "desktop.profile.zulipUnlinkFailed",
    "profile-zulip-unlink-failed",
);

/// Подтверждение и результат операции над выбранной строкой текущего профиля.
pub(super) struct Unlink {
    page: WeakEntity<ExternalAccounts>, // Экземпляр страницы, открывшей диалог.
    host: WeakEntity<RightPanel>,       // Область диалога текущего входа.
    runtime: RuntimeClient,             // Очередь запросов к Core.
    session: AccountSession,            // Неизменные владелец и поколение входа.
    account: ExternalAccount,           // Исходная строка Zulip с UUID.
    cancel: FocusHandle,                // Начальный фокус на безопасном действии.
    submit: FocusHandle,                // Фокус основной кнопки.
    first_frame: bool,                  // Переносит фокус в диалог один раз.
    action: Action,                     // Разрешённый следующий запрос.
    working: bool,                      // Сетевой запрос ещё выполняется.
    notice: Option<Notice>,             // Безопасная подпись текущего результата.
}

impl Unlink {
    /// Создаёт подтверждение и проверяет, не ждёт ли предыдущая попытка сверки.
    pub(super) fn new(
        page: WeakEntity<ExternalAccounts>,
        host: WeakEntity<RightPanel>,
        runtime: RuntimeClient,
        session: AccountSession,
        account: ExternalAccount,
        cx: &mut Context<Self>,
    ) -> Self {
        let read_runtime = runtime.clone();
        let read_account = account.clone();
        cx.spawn(async move |dialog, cx| {
            let needs_check = read_runtime
                .request(move |services| async move {
                    services
                        .messenger
                        .zulip_unlink_needs_reconciliation(&read_account)
                })
                .await;
            let _ = dialog.update(cx, |dialog, cx| {
                (dialog.action, dialog.notice) = match needs_check {
                    Ok(false) => (Action::Unlink, None),
                    Ok(true) | Err(_) => (Action::Check, Some(UNKNOWN)),
                };
                cx.notify();
            });
        })
        .detach();
        Self {
            page,
            host,
            runtime,
            session,
            account,
            cancel: cx.focus_handle().tab_stop(true),
            submit: cx.focus_handle().tab_stop(true),
            first_frame: true,
            action: Action::Inspect,
            working: false,
            notice: None,
        }
    }

    /// Разрешает закрытие по Escape или фону после обработки ответа.
    pub(super) fn working(&self) -> bool {
        self.working
    }

    /// Показывает доступность команды и метку текущего сообщения для UI-теста.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_state(&self) -> (bool, Option<&'static str>) {
        (
            !self.working && !matches!(self.action, Action::Inspect),
            self.notice.map(|(_, selector)| selector),
        )
    }

    /// Использует отдельный запрос чтения, если пользователь нажал проверку статуса.
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.working || matches!(self.action, Action::Inspect) {
            return;
        }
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
        self.working = true;
        self.notice = None;
        cx.notify();

        let page = self.page.clone();
        let host = self.host.clone();
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        let request_session = session.clone();
        let account = self.account.clone();
        let checking = matches!(self.action, Action::Check);
        let modal_id = cx.entity_id();
        let op_id = uuid::Uuid::new_v4();
        log::debug!("zulip unlink started op_id={op_id} check_only={checking}");
        // Запрос должен закончиться даже после переключения профиля.
        cx.spawn_in(window, async move |dialog, cx| {
            let result = runtime
                .request(move |services| async move {
                    if checking {
                        services
                            .messenger
                            .reconcile_zulip_unlink(
                                &services.auth,
                                &request_session.owner,
                                request_session.generation,
                                &account,
                            )
                            .await
                    } else {
                        services
                            .messenger
                            .unlink_zulip_account(
                                &services.auth,
                                &request_session.owner,
                                request_session.generation,
                                &account,
                            )
                            .await
                    }
                })
                .await;
            log::debug!("zulip unlink finished op_id={op_id} outcome={result:?}");
            let _ = cx.update(|window, app| {
                if matches!(result, Ok(Ok(ZulipUnlinkOutcome::Unlinked))) {
                    let _ = page.update(app, |page, cx| {
                        page.saving = false;
                        cx.notify();
                    });
                    let _ = host.update(app, |host, cx| {
                        // За время запроса пользователь мог заново открыть профиль того же входа.
                        if let Some(current) = host.view_for_account::<ExternalAccounts>(&session) {
                            host.restore_modal_focus_to_header(|opener| {
                                current.read(cx).owns_row_focus(opener)
                            });
                            current.update(cx, ExternalAccounts::reload_after_unlink);
                        }
                        if host.modal_has_entity(modal_id) {
                            host.close_modal(window, cx);
                        }
                    });
                    return;
                }
                let _ = page.update(app, |page, cx| {
                    page.saving = false;
                    cx.notify();
                });
                let _ = dialog.update(app, |dialog, cx| {
                    dialog.working = false;
                    (dialog.action, dialog.notice) = match result {
                        Ok(Ok(ZulipUnlinkOutcome::StillLinked)) => (Action::Retry, Some(LINKED)),
                        Ok(Err(ZulipUnlinkError::OutcomeUnknown | ZulipUnlinkError::Auth(_)))
                        | Err(RequestError::Stopped) => (Action::Check, Some(UNKNOWN)),
                        Ok(Err(ZulipUnlinkError::AlreadyUpdating)) => (Action::Check, Some(BUSY)),
                        _ if checking => (Action::Check, Some(UNKNOWN)),
                        Ok(Err(ZulipUnlinkError::Forbidden)) => (Action::Retry, Some(FORBIDDEN)),
                        _ => (Action::Retry, Some(FAILED)),
                    };
                    cx.notify();
                });
            });
        })
        .detach();
    }
}

impl Render for Unlink {
    /// Показывает последствия, отмену и действие для текущего результата.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if std::mem::take(&mut self.first_frame) {
            window.focus(&self.cancel);
        }
        let palette = Palette::for_window(window, cx);
        let language = Preferences::read(cx).language;
        let action_key = match self.action {
            Action::Inspect | Action::Unlink => "desktop.profile.zulipUnlinkConfirm",
            Action::Check => "desktop.profile.zulipUnlinkCheck",
            Action::Retry => "desktop.profile.zulipUnlinkRetry",
        };
        let mut submit = Button::new("profile-zulip-unlink-submit", language.tr(action_key));
        submit.appearance = ButtonAppearance::Primary;
        submit.disabled = self.working || matches!(self.action, Action::Inspect);
        let mut cancel = Button::new("profile-zulip-unlink-cancel", language.tr("common.cancel"));
        cancel.appearance = ButtonAppearance::Ghost;
        cancel.disabled = self.working;
        let dialog = cx.weak_entity();
        let host = self.host.clone();
        let modal_id = cx.entity_id();

        div()
            .id("profile-zulip-unlink-dialog")
            .debug_selector(|| "profile-zulip-unlink-dialog".into())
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
                language.tr("desktop.profile.zulipUnlinkTitle"),
            ))
            .when_some(self.account.origin.clone(), |dialog, origin| {
                dialog.child(label(palette, TextRole::Label, origin))
            })
            .child(label(
                palette,
                TextRole::Body,
                language.tr("desktop.profile.zulipUnlinkBody"),
            ))
            .when(
                self.working || matches!(self.action, Action::Inspect),
                |dialog| {
                    let key = if matches!(self.action, Action::Inspect | Action::Check) {
                        "desktop.profile.zulipUnlinkChecking"
                    } else {
                        "desktop.profile.zulipUnlinkWorking"
                    };
                    dialog.child(
                        label(palette, TextRole::Caption, language.tr(key))
                            .debug_selector(|| "profile-zulip-unlink-working".into()),
                    )
                },
            )
            .children(self.notice.map(|(key, selector)| {
                label(palette, TextRole::Caption, language.tr(key))
                    .text_color(palette.danger)
                    .debug_selector(move || selector.into())
            }))
            .child(
                div()
                    .flex()
                    .flex_wrap()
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
                            .debug_selector(|| "profile-zulip-unlink-cancel".into()),
                    )
                    .child(
                        submit
                            .render(palette, Some(&self.submit), move |window, app| {
                                let _ = dialog.update(app, |dialog, cx| dialog.submit(window, cx));
                            })
                            .debug_selector(|| "profile-zulip-unlink-submit".into()),
                    ),
            )
    }
}

//! Связывает просроченный аккаунт с повторным входом. Текущий аккаунт получает форму в рабочей
//! области, другой открывается в диалоге поверх выбранного контекста.

use gpui::{AppContext, Context, Entity, Window};
use workspace_core::auth::SessionStatus;

use super::{AccountSession, Client, ReturnFocus, SignIn, SignInAction};
use crate::gpui_client::{
    preferences::Preferences,
    ui::{NotificationTone, Toast, ToastPosition},
};

/// Открытая форма для одного точного поколения просроченного аккаунта.
pub(super) struct RecoveryForm {
    target: AccountSession, // Вход, для которого запрашиваем новый доступ.
    visible_over: Option<AccountSession>, // Выбранный вход под диалогом. None для формы в рабочей области.
    modal_open: bool,                     // Общий хост уже показывает диалог этой формы.
    form: Entity<SignIn>,                 // Поля и ожидающая операция формы входа.
}

impl RecoveryForm {
    /// Даёт тесту текущее состояние формы, пока она ещё принадлежит окну.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn form_for_test(&self) -> &Entity<SignIn> {
        &self.form
    }
}

impl Client {
    /// При выборе просроченного аккаунта открывает его форму, сохраняя текущий маршрут.
    pub(super) fn select_for_recovery(
        &mut self,
        target: &AccountSession,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.status().is_some() || !self.needs_recovery(target) {
            return false;
        }
        self.open_recovery(target.clone(), cx);
        true
    }

    /// Оставляет форму только пока актуальны её цель и рабочая область под ней.
    pub(super) fn reconcile_recovery(&mut self, cx: &mut Context<Self>) {
        if let Some(recovery) = &self.recovery {
            let visible = recovery.visible_over.as_ref().unwrap_or(&recovery.target);
            if self.status().is_none()
                && self.sign_in.is_none()
                && self.shell.selected() == Some(visible)
                && self.needs_recovery(&recovery.target)
            {
                return;
            }
            if recovery.visible_over.is_none() {
                self.restore_focus = Some(ReturnFocus::Workspace);
            }
            self.leave_recovery(cx);
            log::debug!("event=workspace_recovery_target_changed");
        }
        if self.status().is_none()
            && self.sign_in.is_none()
            && let Some(target) = self
                .shell
                .selected()
                .filter(|target| self.needs_recovery(target))
        {
            self.open_recovery(target.clone(), cx);
        }
    }

    /// Возвращает форму, которую окно показывает вместо недоступной рабочей области.
    pub(super) fn inline_recovery(&self) -> Option<Entity<SignIn>> {
        self.recovery
            .as_ref()
            .filter(|recovery| recovery.visible_over.is_none())
            .map(|recovery| recovery.form.clone())
    }

    /// Сообщает, что выбранному аккаунту доступны только действия входа и переключения.
    pub(super) fn selected_requires_recovery(&self) -> bool {
        self.selected_session_status() == Some(SessionStatus::ReauthenticationRequired)
    }

    /// Подключает диалог к общему хосту, который отвечает за затемнение, Tab и возврат фокуса.
    pub(super) fn sync_recovery_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(recovery) = &mut self.recovery
            && let Some(visible_over) = &recovery.visible_over
        {
            let form = recovery.form.clone();
            let panel = self.right_panel.read(cx);
            if recovery.modal_open {
                if !panel.modal_has_entity(form.entity_id()) {
                    // При клике по фону хост закрывает диалог сам. Отпускаем и его форму.
                    self.leave_recovery(cx);
                    self.reconcile_recovery(cx);
                }
            } else if !panel.has_modal() {
                let opener = window
                    .focused(cx)
                    .unwrap_or_else(|| self.initial_focus.clone());
                let form_id = form.entity_id();
                let weak_form = form.downgrade();
                self.right_panel.update(cx, |panel, cx| {
                    panel.open_modal(visible_over, opener, window, cx, |_, _| form);
                    if panel.modal_has_entity(form_id) {
                        panel.set_modal_dismiss(move |app| {
                            weak_form
                                .upgrade()
                                .is_none_or(|form| form.read(app).try_cancel_recovery())
                        });
                    }
                });
                recovery.modal_open = true;
            } else {
                self.leave_recovery(cx);
                self.reconcile_recovery(cx);
            }
        } else if self.right_panel.read(cx).modal_is::<SignIn>() {
            self.right_panel
                .update(cx, |panel, cx| panel.close_modal(window, cx));
        }
    }

    /// Создаёт форму по актуальному снимку и связывает отмену с её экземпляром.
    fn open_recovery(&mut self, target: AccountSession, cx: &mut Context<Self>) {
        if self
            .recovery
            .as_ref()
            .is_some_and(|open| open.target == target)
        {
            return;
        }
        self.leave_recovery(cx);
        let visible_over = self
            .shell
            .selected()
            .filter(|selected| **selected != target)
            .cloned();
        if visible_over.is_none() {
            // Снимаем открытый профиль и его диалоги сразу при потере доступа.
            self.right_panel.update(cx, |panel, cx| {
                panel.set_context(None, None, cx);
                panel.set_context(Some(&target), None, cx);
            });
        }
        let login = self
            .shell
            .accounts()
            .iter()
            .find(|account| account.session == target)
            .and_then(|account| account.login.as_deref());
        let form = cx.new(|cx| {
            SignIn::recover(
                self.runtime.clone(),
                target.clone(),
                login,
                visible_over.is_some(),
                cx,
            )
        });
        cx.subscribe(&form, |client, sender, action, cx| {
            if matches!(action, SignInAction::Cancel)
                && client
                    .recovery
                    .as_ref()
                    .is_some_and(|recovery| recovery.form == sender)
            {
                client.recovery = None;
                client.reconcile_recovery(cx);
                log::debug!("event=workspace_recovery_cancelled");
                cx.notify();
            }
        })
        .detach();
        self.recovery = Some(RecoveryForm {
            target,
            visible_over,
            modal_open: false,
            form,
        });
        log::debug!("event=workspace_recovery_opened");
        cx.notify();
    }

    /// Снимает форму. Если запись уже началась, оболочка ещё дождётся её результата.
    fn leave_recovery(&mut self, cx: &mut Context<Self>) {
        let Some(recovery) = self.recovery.take() else {
            return;
        };
        if recovery.form.read(cx).try_cancel_recovery() {
            return;
        }
        let Some(completion) = recovery
            .form
            .update(cx, |form, _| form.take_recovery_completion())
        else {
            return;
        };
        let target = recovery.target;
        cx.spawn(async move |client, cx| {
            if let Ok(Err(error)) = completion.await {
                log::debug!("event=workspace_recovery_background_save_failed reason={error:?}");
                let _ = client.update(cx, |client, cx| {
                    client.show_recovery_save_error(&target, cx);
                });
            }
        })
        .detach();
    }

    /// Показывает ошибку прежнего входа поверх текущего маршрута, пока тот вход просрочен.
    fn show_recovery_save_error(&self, target: &AccountSession, cx: &mut Context<Self>) {
        let Some(account) = self.shell.accounts().iter().find(|account| {
            &account.session == target && account.status == SessionStatus::ReauthenticationRequired
        }) else {
            return;
        };
        let label = self
            .known_account_label(account)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{} · {}", target.owner.server, target.owner.project_id));
        let language = Preferences::read_for(cx, &target.owner).language;
        let toast = Toast::new(
            language.tr_with("desktop.auth.recoverySaveFailed", &[("account", &label)]),
            ToastPosition::BottomRight,
        )
        .with_tone(NotificationTone::Error);
        self.toasts.update(cx, |host, cx| host.show(toast, cx));
    }

    /// Проверяет точный вход в текущем снимке, чтобы не открыть форму по устаревшему клику.
    fn needs_recovery(&self, session: &AccountSession) -> bool {
        self.shell.accounts().iter().any(|account| {
            &account.session == session && account.status == SessionStatus::ReauthenticationRequired
        })
    }
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };

    use gpui::{Modifiers, TestAppContext, VisualTestContext, px, size};

    use super::*;
    use crate::gpui_client::{Options, bind_keys, contracts::RuntimeExit, runtime::RuntimeClient};

    /// Ждёт следующего состояния окна после ответа фонового потока.
    fn wait_until(
        ui: &mut VisualTestContext,
        stage: &str,
        mut ready: impl FnMut(&mut VisualTestContext) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(8);
        loop {
            ui.run_until_parked();
            if ready(ui) {
                return;
            }
            assert!(Instant::now() < deadline, "Не дождались: {stage}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Сохраняет выбор A и показывает ошибку записи B после ухода с формы восстановления.
    #[gpui::test]
    fn failed_recovery_save_is_visible_after_switching_accounts(cx: &mut TestAppContext) {
        cx.update(bind_keys);
        let profile = tempfile::tempdir().unwrap();
        let (saving, started) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        let (runtime, events, a, b) = RuntimeClient::start_recovery_with_save_failure_for_test(
            profile.path().into(),
            saving,
            release,
        );
        let (client, ui) = cx.add_window_view(|_, cx| {
            Client::new(
                Options {
                    active: Some(b.account_id.clone()),
                    ..Options::default()
                },
                runtime.clone(),
                cx,
            )
        });
        ui.simulate_resize(size(px(720.), px(650.)));
        ui.update(|_, app| {
            let subscription = events.attach(&client, app, Client::handle_runtime);
            client.update(app, |view, cx| view.attach(subscription, cx));
        });
        wait_until(ui, "активный A и форма B", |ui| {
            ui.read(|app| {
                let view = client.read(app);
                view.inline_recovery().is_some()
                    && view.shell.accounts().iter().any(|account| {
                        account.session.owner == a && account.status == SessionStatus::Active
                    })
            }) && ui.debug_bounds("sign-in-password").is_some()
        });
        ui.simulate_input(&b.user_id);
        ui.simulate_keystrokes("tab");
        ui.simulate_input("test-password");
        ui.simulate_keystrokes("enter");
        wait_until(ui, "запрос OTP", |ui| {
            ui.debug_bounds("sign-in-otp").is_some()
        });
        ui.simulate_input("123456");
        ui.simulate_keystrokes("enter");
        wait_until(ui, "начало записи B", |_| {
            started.try_recv().is_ok()
        });

        let index = ui.read(|app| {
            client
                .read(app)
                .shell
                .accounts()
                .iter()
                .position(|account| account.session.owner == a)
                .unwrap()
        });
        let selector = ["workspace-account-0", "workspace-account-1"][index];
        let button = ui
            .debug_bounds(selector)
            .expect("кнопка A доступна во время записи");
        ui.simulate_click(button.center(), Modifiers::none());
        ui.run_until_parked();
        ui.read(|app| {
            let view = client.read(app);
            assert_eq!(
                view.shell.selected().map(|session| &session.owner),
                Some(&a)
            );
            assert!(view.inline_recovery().is_none());
        });

        resume.send(()).unwrap();
        wait_until(
            ui,
            "ошибка записи в рабочем окне A",
            |ui| ui.debug_bounds("workspace-toast").is_some(),
        );
        ui.read(|app| {
            let view = client.read(app);
            assert_eq!(
                view.shell.selected().map(|session| &session.owner),
                Some(&a)
            );
            assert!(view.shell.accounts().iter().any(|account| {
                account.session.owner == b
                    && account.status == SessionStatus::ReauthenticationRequired
            }));
        });
        assert_eq!(
            futures::executor::block_on(runtime.shutdown()),
            RuntimeExit::Clean
        );
    }
}

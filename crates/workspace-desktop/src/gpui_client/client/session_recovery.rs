//! Связывает просроченный аккаунт с повторным входом. Текущий аккаунт получает форму в рабочей
//! области, другой открывается в диалоге поверх выбранного контекста.

use gpui::{AppContext, Context, Entity, Window};
use workspace_core::auth::SessionStatus;

use super::{AccountSession, Client, ReturnFocus, SignIn, SignInAction};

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
            recovery.form.read(cx).try_cancel_recovery();
            self.recovery = None;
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
                    self.recovery = None;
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
                self.recovery = None;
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
        if let Some(recovery) = &self.recovery {
            recovery.form.read(cx).try_cancel_recovery();
        }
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

    /// Проверяет точный вход в текущем снимке, чтобы не открыть форму по устаревшему клику.
    fn needs_recovery(&self, session: &AccountSession) -> bool {
        self.shell.accounts().iter().any(|account| {
            &account.session == session && account.status == SessionStatus::ReauthenticationRequired
        })
    }
}

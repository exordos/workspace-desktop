//! Загружает подписи для сохранённых входов, в которых раньше не сохранялся логин.
//! В памяти остаётся только подпись для соответствующего поколения входа.

use gpui::Context;
use workspace_core::auth::SessionStatus;

use super::{AccountSession, Client};

impl Client {
    /// После нового снимка читает подписи старых входов независимо от выбора в окне.
    pub(super) fn sync_legacy_account_labels(&mut self, cx: &mut Context<Self>) {
        let accounts = self.shell.accounts();
        self.legacy_account_labels.retain(|session, _| {
            accounts.iter().any(|account| {
                account.session == *session
                    && account.login.is_none()
                    && account.status != SessionStatus::SigningOut
            })
        });
        for account in accounts {
            let session = &account.session;
            if account.status != SessionStatus::Active
                || account.login.is_some()
                || session.user_uuid().is_none()
                || self.labels.contains_key(&session.owner.account_id)
                || self.legacy_account_labels.contains_key(session)
            {
                continue;
            }
            // Снимки со счётчиками и открытия меню не запускают чтение заново.
            self.legacy_account_labels.insert(session.clone(), None);
            let session = session.clone();
            let runtime = self.runtime.clone();
            cx.spawn(async move |client, cx| {
                let requested = session.clone();
                let label = runtime
                    .request(move |services| async move {
                        services
                            .messenger
                            .own_profile_summary(
                                &services.sync,
                                &requested.owner,
                                requested.generation,
                            )
                            .await
                            .map(|profile| profile.email.unwrap_or(profile.display_name))
                    })
                    .await;
                let _ = client.update(cx, |client, cx| {
                    // Приоритет у видимого профиля, если за время запроса его уже загрузили.
                    if !matches!(client.legacy_account_labels.get(&session), Some(None)) {
                        return;
                    }
                    if let Ok(Ok(label)) = label
                        && client.remember_legacy_account_label(&session, label)
                    {
                        client.refresh_top_bar_accounts(cx);
                    } else {
                        // Следующий снимок может запустить повтор после завершения этого запроса.
                        client.legacy_account_labels.remove(&session);
                    }
                });
            })
            .detach();
        }
    }

    /// Запоминает подпись активной старой записи и возвращает false для прежнего входа.
    pub(super) fn remember_legacy_account_label(
        &mut self,
        session: &AccountSession,
        label: String,
    ) -> bool {
        if !self.shell.accounts().iter().any(|account| {
            account.session == *session
                && account.login.is_none()
                && account.status == SessionStatus::Active
        }) {
            return false;
        }
        self.legacy_account_labels
            .insert(session.clone(), Some(label));
        true
    }
}

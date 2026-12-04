//! Устанавливает подготовленный пакет на macOS по клику или при обычном выходе.

use std::{fs, path::PathBuf};

use gpui::Context;

use super::{Status, Transfer, UpdateCheck, package::Prepared, transport};
use crate::gpui_client::{platform_window::WindowPlatform, preferences::Preferences};

impl UpdateCheck {
    /// Сохраняет настройку профиля и проверяет, можно ли сразу подготовить доступный выпуск.
    pub(in crate::gpui_client::client) fn set_automatic(
        &mut self,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if Preferences::set_automatic_updates(cx, enabled).is_err() {
            log::warn!("event=workspace_auto_update_preference_failed");
            return;
        }
        if enabled {
            self.check_for_automatic_download(cx);
        } else if matches!(self.transfer, Some((_, Transfer::Staged(_)))) {
            self.transfer = None;
        }
        cx.notify();
    }

    /// Берёт актуальное предложение после проверки, если профиль включил автоматическую установку.
    pub(super) fn check_for_automatic_download(&mut self, cx: &mut Context<Self>) {
        let Status::Available(update) = &self.status else {
            return;
        };
        if !Preferences::automatic_updates(cx)
            || self.offer_skipped(update)
            || update.package.is_none()
            || matches!(
                self.transfer_for(update),
                Some(Transfer::Staged(_) | Transfer::InstallFailed)
            )
        {
            return;
        }
        self.start_download(&update.tag.clone(), true, cx);
    }

    /// Хранит подготовленный пакет до выхода. На момент выхода заново сверяет версию и выбор профиля.
    pub(super) fn stage_install(
        &mut self,
        tag: String,
        prepared: Prepared,
        cx: &mut Context<Self>,
    ) {
        self.transfer = Some((tag.clone(), Transfer::Staged(prepared)));
        let updates = cx.entity().downgrade();
        WindowPlatform::set_update_on_quit(cx, move |clean, app| {
            let _ = updates.update(app, |state, cx| {
                if Preferences::automatic_updates(cx)
                    && matches!(&state.status, Status::Available(update) if !state.offer_skipped(update))
                    && let Some(prepared) = state.take_staged(&tag)
                {
                    apply(&tag, prepared, state.install_failure_marker(&tag), clean);
                }
            });
        });
        cx.notify();
    }

    /// Устанавливает уже скачанный выпуск по явному действию и перезапускает клиент.
    pub(super) fn install_staged(&mut self, tag: &str, cx: &mut Context<Self>) -> bool {
        let Some(prepared) = self.take_staged(tag) else {
            return false;
        };
        self.restart_for_install(tag.to_owned(), prepared, cx);
        true
    }

    /// Не отдаёт устаревший пакет, даже если его загрузка уже завершилась.
    fn take_staged(&mut self, tag: &str) -> Option<Prepared> {
        if !matches!(&self.status, Status::Available(update)
            if update.tag == tag && matches!(self.transfer_for(update), Some(Transfer::Staged(_))))
        {
            return None;
        }
        let (_, Transfer::Staged(prepared)) = self.transfer.take()? else {
            return None;
        };
        Some(prepared)
    }

    /// После штатного завершения применяет уже проверенный пакет и открывает приложение снова.
    pub(super) fn restart_for_install(
        &mut self,
        tag: String,
        prepared: Prepared,
        cx: &mut Context<Self>,
    ) {
        self.transfer = Some((tag.clone(), Transfer::Installing));
        let marker = self.install_failure_marker(&tag);
        cx.notify();
        WindowPlatform::restart_for_update(cx, move |clean| apply(&tag, prepared, marker, clean));
    }

    /// Возвращает путь к отметке результата, чтобы ошибка появилась после перезапуска.
    fn install_failure_marker(&self, tag: &str) -> Option<PathBuf> {
        self.profile
            .as_deref()
            .map(|profile| transport::marker(profile, tag, "install-failed"))
    }
}

/// Применяет замену после сохранения данных и запоминает результат на следующий запуск.
fn apply(tag: &str, prepared: Prepared, marker: Option<PathBuf>, clean: bool) {
    let result = if clean {
        prepared.install()
    } else {
        Err("shutdown")
    };
    match result {
        Ok(()) => {
            if let Some(marker) = marker {
                let _ = fs::remove_file(marker);
            }
            log::info!("event=workspace_update_install_finished tag={tag}");
        }
        Err(reason) => {
            log::warn!("event=workspace_update_install_failed tag={tag} reason={reason}");
            if let Some(marker) = marker {
                let _ = transport::record_marker(&marker);
            }
        }
    }
}

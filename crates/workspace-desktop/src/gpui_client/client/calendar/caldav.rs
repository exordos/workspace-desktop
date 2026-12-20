//! Связывает форму CalDAV с Core. UUID незавершённой попытки переживает закрытие страницы.

use std::{cell::Cell, rc::Rc};

use gpui::{Context, Task};
use uuid::Uuid;
use workspace_core::calendar::{CalDavConnection, CalDavError, CalDavStatus};

use crate::gpui_client::calendar::{
    CalendarCaldavConnection, CalendarCaldavCredentials, CalendarCaldavError, CalendarCaldavIntent,
    CalendarCaldavState, CalendarCaldavStatus,
};

use super::{AccountSession, LiveCalendar, LoadState};

/// Единственные данные CalDAV, которые оболочка сохраняет для скрытой страницы входа.
pub(in crate::gpui_client::client) type PendingCalDav = Rc<Cell<Option<Uuid>>>;

/// Снимок формы и запросы, которые отменяются при уходе из календаря.
pub(super) struct CaldavPage {
    pending: PendingCalDav, // UUID отправленной попытки до достоверного исхода.
    state: CalendarCaldavState, // Безопасный снимок, без реквизитов подключения.
    list: Option<Task<()>>, // Загрузка списка подключений.
    create: Option<Task<()>>, // Создание или сверка попытки.
}

impl CaldavPage {
    /// Получает UUID уже отправленной попытки, если этот вход открывает календарь снова.
    pub(super) fn new(pending: PendingCalDav) -> Self {
        let state = CalendarCaldavState {
            create_error: pending.get().map(|_| CalendarCaldavError::Unknown),
            ..CalendarCaldavState::default()
        };
        Self {
            pending,
            state,
            list: None,
            create: None,
        }
    }

    /// Прерывает запросы скрытой страницы, сохраняет UUID возможной записи.
    pub(super) fn cancel(&mut self) {
        self.list.take();
        self.create.take();
    }
}

impl LiveCalendar {
    /// Связывает кнопки формы со списком, отправкой и обновлением расписания.
    pub(super) fn handle_caldav_intent(
        &mut self,
        intent: &CalendarCaldavIntent,
        cx: &mut Context<Self>,
    ) {
        match intent {
            CalendarCaldavIntent::Open => self.load_caldav_connections(cx),
            CalendarCaldavIntent::Refresh => {
                self.caldav.list.take();
                self.load_caldav_connections(cx);
                self.refresh_calendar(cx);
            }
            CalendarCaldavIntent::Create(credentials) => {
                if let Some(credentials) = credentials.borrow_mut().take() {
                    self.create_caldav_connection(credentials, cx);
                }
            }
        }
    }

    /// Читает подключения отдельно от расписания и подтверждает UUID, если запись уже видна.
    fn load_caldav_connections(&mut self, cx: &mut Context<Self>) {
        if self.caldav.list.is_some() || self.caldav.create.is_some() {
            return;
        }
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        self.caldav.state.load = Some(LoadState::Loading);
        self.publish_caldav(cx);
        self.caldav.list = Some(cx.spawn(async move |page, cx| {
            let reply = runtime
                .request(move |services| async move {
                    services.calendar.caldav_connections(&owner, generation).await
                })
                .await;
            let _ = page.update(cx, |page, cx| {
                page.caldav.list = None;
                page.caldav.state.load = Some(match reply {
                    Ok(Ok(items)) => {
                        if let Some(id) = page.caldav.pending.get()
                            && items.iter().any(|item| item.id == id)
                        {
                            tracing::debug!(event = "calendar_caldav_create_reconciled", op_id = %id);
                            page.caldav.pending.set(None);
                            page.caldav.state.create_error = None;
                        }
                        page.caldav.state.connections = items.into_iter().map(connection).collect();
                        LoadState::Ready
                    }
                    Ok(Err(CalDavError::Forbidden)) => {
                        LoadState::Error(page.language.tr("calendar.error.forbidden").to_owned())
                    }
                    _ => LoadState::Error(page.language.tr("calendar.error.unavailable").to_owned()),
                });
                page.publish_caldav(cx);
            });
        }));
    }

    /// Фиксирует UUID до отправки и передаёт реквизиты в отменяемый запрос без копирования.
    fn create_caldav_connection(
        &mut self,
        credentials: CalendarCaldavCredentials,
        cx: &mut Context<Self>,
    ) {
        if self.caldav.create.is_some() {
            return;
        }
        let previous = self.caldav.pending.get();
        let id = previous.unwrap_or_else(Uuid::new_v4);
        self.caldav.pending.set(Some(id));
        if self.caldav.list.take().is_some() {
            self.caldav.state.load = Some(LoadState::Ready);
        }
        self.caldav.state.creating = true;
        self.caldav.state.create_error = None;
        self.publish_caldav(cx);
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        tracing::debug!(event = "calendar_caldav_create_started", op_id = %id, retry = previous.is_some());
        self.caldav.create =
            Some(cx.spawn(async move |page, cx| {
                let reply = runtime
                    .request(move |services| async move {
                        // Сначала проверяем исход той же попытки, если сервер мог уже принять её.
                        if previous.is_some()
                            && let Some(item) = services
                                .calendar
                                .caldav_connection(&owner, generation, id)
                                .await?
                        {
                            return Ok(item);
                        }
                        services
                            .calendar
                            .create_caldav_connection(
                                &owner,
                                generation,
                                id,
                                &credentials.url,
                                &credentials.username,
                                credentials.password,
                            )
                            .await
                    })
                    .await;
                let _ = page.update(cx, |page, cx| {
                page.caldav.create = None;
                page.caldav.state.creating = false;
                let outcome = match reply {
                    Ok(Ok(item)) => {
                        page.caldav.pending.set(None);
                        page.caldav.state.connections.retain(|row| row.id != item.id);
                        page.caldav.state.connections.insert(0, connection(item));
                        page.caldav.state.load = Some(LoadState::Ready);
                        "confirmed"
                    }
                    Ok(Err(CalDavError::UnknownOutcome(_)))
                    | Err(super::RequestError::Stopped) => {
                        page.caldav.state.create_error = Some(CalendarCaldavError::Unknown);
                        "unknown"
                    }
                    _ if previous.is_some() => {
                        // Повторный отказ не определяет исход первого POST.
                        page.caldav.state.create_error = Some(CalendarCaldavError::Unknown);
                        "unknown"
                    }
                    failure => {
                        page.caldav.pending.set(None);
                        page.caldav.state.create_error = Some(match failure {
                            Ok(Err(CalDavError::Forbidden)) => CalendarCaldavError::Forbidden,
                            Ok(Err(CalDavError::Validation)) => CalendarCaldavError::Validation,
                            _ => CalendarCaldavError::Failed,
                        });
                        "rejected"
                    }
                };
                tracing::debug!(event = "calendar_caldav_create_finished", op_id = %id, outcome);
                page.publish_caldav(cx);
            });
            }));
    }

    /// Передаёт подключения форме независимо от загрузки расписания.
    fn publish_caldav(&self, cx: &mut Context<Self>) {
        self.view.update(cx, |view, cx| {
            view.set_caldav_state(self.caldav.state.clone(), cx)
        });
    }

    /// Доступ к безопасному состоянию подключений для проверки рабочего маршрута.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client::client) fn tested_caldav(&self) -> &CalendarCaldavState {
        &self.caldav.state
    }
}

/// Переводит серверный статус в значения, которые умеет показать форма.
fn connection(item: CalDavConnection) -> CalendarCaldavConnection {
    let status = if item.disabled {
        CalendarCaldavStatus::Disabled
    } else {
        match item.status {
            CalDavStatus::New => CalendarCaldavStatus::New,
            CalDavStatus::Syncing => CalendarCaldavStatus::Syncing,
            CalDavStatus::Active => CalendarCaldavStatus::Active,
            CalDavStatus::Error => CalendarCaldavStatus::Error,
            CalDavStatus::Unknown => CalendarCaldavStatus::Unknown,
        }
    };
    CalendarCaldavConnection {
        id: item.id,
        status,
    }
}

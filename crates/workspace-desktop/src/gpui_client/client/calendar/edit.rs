//! Выполняет изменения календаря для текущего входа и обновляет расписание.
//! После переноса последующее изменение использует подтверждённый сервером календарь.

use gpui::Context;
use uuid::Uuid;
use workspace_core::calendar::{CalendarCreateError, CalendarEventUpdate};

use super::{AccountSession, LiveCalendar};
use crate::gpui_client::calendar::CalendarEditIntent;

impl LiveCalendar {
    /// Отправляет изменение и отбрасывает ответы после закрытия страницы.
    pub(super) fn handle_edit(&mut self, intent: CalendarEditIntent, cx: &mut Context<Self>) {
        if self.edit_task.is_some() {
            return;
        }
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        self.edit_task = Some(cx.spawn(async move |page, cx| {
            let reply = runtime
                .request(move |services| async move {
                    match intent {
                        CalendarEditIntent::Calendar(name) => services
                            .calendar
                            .create_calendar(&owner, generation, Uuid::new_v4(), &name)
                            .await
                            .map(|_| None)
                            .map_err(|error| (None, error)),
                        CalendarEditIntent::Event {
                            id,
                            calendar_id,
                            title,
                            start,
                            end,
                        } => {
                            let mut event = services
                                .calendar
                                .event(&owner, generation, id)
                                .await
                                .map_err(|error| (None, CalendarCreateError::from(error)))?
                                .ok_or((None, CalendarCreateError::Forbidden))?;
                            let convert = |value: Option<chrono::NaiveDateTime>, original: &str| {
                                match value {
                                    Some(value) => {
                                        crate::platform::message_time::local_datetime_to_utc(value)
                                            .map(|time| time.as_str().to_owned())
                                    }
                                    None => Some(original.to_owned()),
                                }
                            };
                            let (Some(start), Some(end)) = (
                                convert(start, &event.starts_at),
                                convert(end, &event.ends_at),
                            ) else {
                                return Err((None, CalendarCreateError::Validation));
                            };
                            let title = title.unwrap_or_else(|| event.title.clone());
                            let unchanged = event.title == title
                                && event.starts_at == start
                                && event.ends_at == end;
                            let update = CalendarEventUpdate::new(&event, title, start, end)
                                .map_err(|error| (None, error))?;
                            let mut moved = None;
                            if let Some(destination) =
                                calendar_id.filter(|id| *id != event.calendar_id)
                            {
                                event = services
                                    .calendar
                                    .move_event(&owner, generation, &event, destination)
                                    .await
                                    .map_err(|error| (None, error))?;
                                moved = Some(destination);
                            }
                            if unchanged {
                                Ok(Some(event))
                            } else {
                                services
                                    .calendar
                                    .update_event(&owner, generation, &event, &update)
                                    .await
                                    .map(Some)
                                    .map_err(|error| (moved, error))
                            }
                        }
                    }
                })
                .await;
            let _ = page.update(cx, |page, cx| {
                page.edit_task = None;
                match reply {
                    Ok(Ok(Some(event))) => {
                        // Старые диапазоны могли содержать прежнее положение события.
                        for slot in page.ranges.values_mut() {
                            if let Some(range) = &mut slot.confirmed {
                                range.events.retain(|row| row.id != event.id);
                            }
                        }
                        page.created_events.remove(&event.id);
                        page.confirm_created_event(event, cx);
                        page.view
                            .update(cx, |view, cx| view.finish_editor(true, cx));
                        page.refresh_from_server(cx);
                    }
                    Ok(Ok(None)) => {
                        page.view
                            .update(cx, |view, cx| view.finish_editor(true, cx));
                        page.catalog_fresh_until = None;
                        page.refresh_from_server(cx);
                    }
                    Ok(Err((_, error))) if session_lost(&error) => {
                        let message = page
                            .language
                            .tr("calendar.error.sessionUnavailable")
                            .to_owned();
                        page.clear_access(message);
                        page.view.update(cx, |view, cx| view.edit_unconfirmed(cx));
                        page.publish_schedule(cx);
                    }
                    Ok(Err((moved, error)))
                        if !matches!(error, CalendarCreateError::UnknownOutcome(_)) =>
                    {
                        page.view
                            .update(cx, |view, cx| view.edit_rejected(moved, cx));
                        if moved.is_some() {
                            page.catalog_fresh_until = None;
                            page.refresh_from_server(cx);
                        }
                    }
                    _ => {
                        // Запрос мог изменить календарь до ошибки следующего шага.
                        // Закрываем форму и заново читаем сервер перед новым изменением.
                        page.view.update(cx, |view, cx| view.edit_unconfirmed(cx));
                        page.catalog_fresh_until = None;
                        page.refresh_from_server(cx);
                        if let Some(slot) = page.ranges.get_mut(&page.visible_key()) {
                            slot.error =
                                Some(page.language.tr("calendar.create_failed").to_owned());
                        }
                        page.publish_schedule(cx);
                    }
                }
            });
        }));
    }
}

/// Проверяет, что прежний вход больше не даёт доступ к данным.
fn session_lost(error: &CalendarCreateError) -> bool {
    use workspace_core::auth::{AuthError, IamError};
    matches!(
        error,
        CalendarCreateError::Unauthorized
            | CalendarCreateError::Auth(
                AuthError::SessionUnavailable
                    | AuthError::ReauthenticationRequired
                    | AuthError::LogoutPending
                    | AuthError::Iam(IamError::ReauthenticationRequired)
            )
    )
}

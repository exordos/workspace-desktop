//! Связывает форму события с Core и сохраняет незавершённую попытку при уходе из календаря.

use std::{cell::RefCell, rc::Rc};

use chrono::NaiveDateTime;
use gpui::{Context, Task};
use uuid::Uuid;
use workspace_core::calendar::{CalendarCreateError as CoreCreateError, CalendarEventDraft};

use crate::{
    gpui_client::calendar::{CalendarCreateError, CalendarCreateIntent},
    platform::message_time::local_datetime_to_utc,
};

use super::{AccountSession, LiveCalendar, PendingCalDav, RequestError};

/// Попытки записи, которые оболочка хранит для одного поколения входа.
#[derive(Clone, Default)]
pub(in crate::gpui_client::client) struct CalendarAttempts {
    pub(super) caldav: PendingCalDav, // UUID незавершённого подключения.
    create: Rc<RefCell<Option<CreateAttempt>>>, // UUID и неизменный ввод для сверки создания.
}

impl CalendarAttempts {
    /// Проверяет, могла ли запись завершиться после закрытия страницы.
    pub(in crate::gpui_client::client) fn needs_reconcile(&self) -> bool {
        self.caldav.get().is_some() || self.create.borrow().is_some()
    }
}

/// Отправленный ввод, который повторяется с тем же UUID и теми же моментами UTC.
struct CreateAttempt {
    draft: CalendarEventDraft, // Запрос Core с календарём и абсолютными моментами.
    title: String,             // Название для восстановления закрытой формы.
    starts_at: NaiveDateTime,  // Введённое местное время начала.
    ends_at: NaiveDateTime,    // Введённое местное время конца.
}

/// Создание одного личного события на текущей странице.
pub(super) struct CreatePage {
    attempt: Rc<RefCell<Option<CreateAttempt>>>, // Общая попытка этого входа.
    pub(super) task: Option<Task<()>>,           // Запрос текущей страницы.
    pub(super) target: Option<Uuid>,             // Подтверждённый каталогом личный календарь.
}

impl CreatePage {
    /// Подключает незавершённую попытку к новой странице этого входа.
    pub(super) fn new(attempts: &CalendarAttempts) -> Self {
        Self {
            attempt: attempts.create.clone(),
            task: None,
            target: None,
        }
    }

    /// Проверяет, может ли форма отправить новое событие или сверить прежнее.
    pub(super) fn available(&self) -> bool {
        self.target.is_some() || self.attempt.borrow().is_some()
    }
}

impl LiveCalendar {
    /// Восстанавливает ввод, если исход прежней отправки ещё нужно проверить.
    pub(super) fn restore_create_attempt(&self, cx: &mut Context<Self>) {
        if let Some(attempt) = self.create.attempt.borrow().as_ref() {
            self.view.update(cx, |view, cx| {
                view.set_create_available(true, cx);
                view.restore_pending_create(
                    attempt.title.clone(),
                    attempt.starts_at,
                    attempt.ends_at,
                    cx,
                );
            });
        }
    }

    /// Проверяет ввод и маршрутизирует один POST или повторную сверку.
    pub(super) fn handle_create_intent(
        &mut self,
        intent: CalendarCreateIntent,
        cx: &mut Context<Self>,
    ) {
        if self.create.task.is_some() {
            return;
        }
        let retry = self.create.attempt.borrow().is_some();
        let draft = match intent {
            CalendarCreateIntent::Retry => {
                let Some(draft) = self
                    .create
                    .attempt
                    .borrow()
                    .as_ref()
                    .map(|item| item.draft.clone())
                else {
                    return;
                };
                draft
            }
            CalendarCreateIntent::Submit {
                title,
                starts_at,
                ends_at,
            } if !retry => {
                let Some(target) = self.create.target else {
                    self.create_failed(CalendarCreateError::Unavailable, cx);
                    return;
                };
                let (Some(start), Some(end)) = (
                    local_datetime_to_utc(starts_at),
                    local_datetime_to_utc(ends_at),
                ) else {
                    self.create_failed(CalendarCreateError::InvalidTime, cx);
                    return;
                };
                let Ok(draft) = CalendarEventDraft::new(
                    Uuid::new_v4(),
                    target,
                    title.clone(),
                    start.as_str().to_owned(),
                    end.as_str().to_owned(),
                ) else {
                    self.create_failed(CalendarCreateError::Failed, cx);
                    return;
                };
                self.create.attempt.replace(Some(CreateAttempt {
                    draft: draft.clone(),
                    title,
                    starts_at,
                    ends_at,
                }));
                draft
            }
            CalendarCreateIntent::Submit { .. } => return,
        };
        let id = draft.id();
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        self.view
            .update(cx, |view, cx| view.set_create_saving(true, cx));
        tracing::debug!(event = "calendar_event_create_started", op_id = %id, retry);
        self.create.task = Some(cx.spawn(async move |page, cx| {
            let reply = runtime
                .request(move |services| async move {
                    if retry {
                        services
                            .calendar
                            .retry_create_event(&owner, generation, &draft)
                            .await
                    } else {
                        services
                            .calendar
                            .create_event(&owner, generation, &draft)
                            .await
                    }
                })
                .await;
            let _ = page.update(cx, |page, cx| {
                page.create.task = None;
                let outcome = match reply {
                    Ok(Ok(event)) => {
                        page.create.attempt.take();
                        page.confirm_created_event(event, cx);
                        page.view.update(cx, |view, cx| view.finish_create(cx));
                        "confirmed"
                    }
                    Ok(Err(CoreCreateError::UnknownOutcome(_))) | Err(RequestError::Stopped) => {
                        page.create_failed(CalendarCreateError::Uncertain, cx);
                        "unknown"
                    }
                    Err(RequestError::Busy) if retry => {
                        page.create_failed(CalendarCreateError::Uncertain, cx);
                        "unknown"
                    }
                    result => {
                        page.create.attempt.take();
                        let error = match result {
                            Ok(Err(CoreCreateError::Forbidden)) => CalendarCreateError::Forbidden,
                            _ => CalendarCreateError::Failed,
                        };
                        page.create_failed(error, cx);
                        "rejected"
                    }
                };
                tracing::debug!(event = "calendar_event_create_finished", op_id = %id, outcome);
            });
        }));
    }

    /// Оставляет введённые поля и показывает, можно ли править их или нужно сверить UUID.
    fn create_failed(&self, error: CalendarCreateError, cx: &mut Context<Self>) {
        self.view.update(cx, |view, cx| {
            view.set_create_available(self.create.available(), cx);
            view.set_create_error(error, cx);
        });
    }
}

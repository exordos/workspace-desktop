//! Форма разового события. Хранит поля, проверяет их и запрашивает сохранение.

use gpui::{IntoElement, SharedString};

use super::*;
use crate::{
    gpui_client::ui::{ButtonAppearance, DateTimePicker, TextInput, TimePrecision, dialog_card},
    platform::message_time::local_datetime_to_utc,
};

/// Действие формы для владельца сохранения.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CalendarCreateIntent {
    Submit {
        title: String,            // Название события.
        starts_at: NaiveDateTime, // Начало в местном времени.
        ends_at: NaiveDateTime,   // Конец в местном времени.
    },
    Retry, // Проверить и при необходимости повторить ту же операцию.
}

/// Результат, который можно показать пользователю.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::gpui_client) enum CalendarCreateError {
    Failed,      // Сервер не принял событие.
    Uncertain,   // Подтверждение записи пока недоступно.
    Unavailable, // Нет доступного личного календаря.
    Forbidden,   // Нет разрешения на создание.
    InvalidTime, // Выбранное местное время нельзя сохранить.
}

/// Поля редактируемой формы.
struct Fields {
    title: Entity<TextInput>,      // Введённое название.
    start: Entity<DateTimePicker>, // Начало в местном времени.
    end: Entity<DateTimePicker>,   // Конец в местном времени.
}

/// Снимок отправленных полей, заблокированных до подтверждения.
struct Draft {
    title: String,        // Отправленное название.
    start: NaiveDateTime, // Отправленное местное начало.
    end: NaiveDateTime,   // Отправленный местный конец.
}

/// Состояние формы и её доступность в текущем календаре.
#[derive(Default)]
pub(super) struct CreateEventForm {
    available: bool,              // Можно открыть форму или проверить сохранение.
    fields: Option<Fields>,       // Поля существуют, пока диалог открыт.
    draft: Option<Draft>,         // Снимок для проверки и повтора того же запроса.
    saving: bool,                 // Операция выполняется.
    focus_after_update: bool,     // Вернуть фокус после смены полей или закрытия.
    notice: Option<&'static str>, // Ключ текста ошибки.
}

impl CalendarView {
    /// Настраивает доступность кнопки создания.
    pub fn set_create_available(&mut self, available: bool, cx: &mut Context<Self>) {
        self.create.available = available;
        cx.notify();
    }

    /// Блокирует форму на время запроса.
    pub(in crate::gpui_client) fn set_create_saving(
        &mut self,
        saving: bool,
        cx: &mut Context<Self>,
    ) {
        self.create.focus_after_update |= self.create.saving != saving;
        self.create.saving = saving;
        if saving {
            self.create.notice = None;
        }
        cx.notify();
    }

    /// Показывает ошибку и оставляет поля для исправления, если исход известен.
    pub(in crate::gpui_client) fn set_create_error(
        &mut self,
        error: CalendarCreateError,
        cx: &mut Context<Self>,
    ) {
        self.create.focus_after_update |= self.create.fields.is_some();
        self.create.saving = false;
        if error != CalendarCreateError::Uncertain {
            self.create.draft = None;
        }
        self.create.notice = Some(match error {
            CalendarCreateError::Failed => "calendar.create_failed",
            CalendarCreateError::Uncertain => "calendar.create_uncertain",
            CalendarCreateError::Unavailable => "calendar.create_unavailable",
            CalendarCreateError::Forbidden => "calendar.create_forbidden",
            CalendarCreateError::InvalidTime => "calendar.create_invalid_time",
        });
        cx.notify();
    }

    /// Закрывает форму и очищает её поля после подтверждения записи.
    pub fn finish_create(&mut self, cx: &mut Context<Self>) {
        self.create = CreateEventForm {
            available: self.create.available,
            focus_after_update: self.create.fields.is_some(),
            ..Default::default()
        };
        cx.notify();
    }

    /// Восстанавливает отправленные поля при возврате на экран.
    pub(in crate::gpui_client) fn restore_pending_create(
        &mut self,
        title: String,
        start: NaiveDateTime,
        end: NaiveDateTime,
        cx: &mut Context<Self>,
    ) {
        self.create.draft = Some(Draft { title, start, end });
        self.set_create_error(CalendarCreateError::Uncertain, cx);
    }

    /// Открывает форму на текущей дате или подставляет отправленные поля.
    fn open_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.create.available || self.create.fields.is_some() {
            return;
        }
        let date = self.state.current_date;
        let (title, start, end) = self.create.draft.as_ref().map_or_else(
            || {
                (
                    "",
                    date.and_hms_opt(9, 0, 0).unwrap(),
                    date.and_hms_opt(10, 0, 0).unwrap(),
                )
            },
            |draft| (draft.title.as_str(), draft.start, draft.end),
        );
        let title = cx.new(|cx| {
            let mut field = TextInput::new("calendar-create-title", "", false, cx);
            field.set_text(title, cx);
            field
        });
        let options = PickerOptions {
            language: self.state.language,
            ..Default::default()
        };
        let start = cx.new(|cx| {
            DateTimePicker::new(
                Some(start),
                self.state.today,
                TimePrecision::Minutes,
                options,
                window,
                cx,
            )
        });
        let end = cx.new(|cx| {
            DateTimePicker::new(
                Some(end),
                self.state.today,
                TimePrecision::Minutes,
                options,
                window,
                cx,
            )
        });
        if self.create.draft.is_none() {
            title.read(cx).focus(window);
        } else {
            window.focus(&self.create_submit_focus);
        }
        self.create.fields = Some(Fields { title, start, end });
        cx.notify();
    }

    /// Закрывает диалог, сохраняя снимок операции с неопределённым исходом.
    fn close_create(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.create.saving {
            self.create.fields = None;
            if self.create.draft.is_none() {
                self.create.notice = None;
            }
            window.focus(&self.create_focus);
            cx.notify();
        }
    }

    /// Проверяет редактируемые поля либо запрашивает повтор отправленных данных.
    fn submit_create(&mut self, cx: &mut Context<Self>) {
        if self.create.saving || !self.create.available {
            return;
        }
        let Some(fields) = self.create.fields.as_ref() else {
            return;
        };
        let intent = if self.create.draft.is_some() {
            CalendarCreateIntent::Retry
        } else {
            let draft = validate(
                fields.title.read(cx).text(),
                fields.start.read(cx).value_for_confirmation(cx),
                fields.end.read(cx).value_for_confirmation(cx),
            );
            let draft = match draft {
                Ok(draft) => draft,
                Err(key) => {
                    self.create.notice = Some(key);
                    cx.notify();
                    return;
                }
            };
            let intent = CalendarCreateIntent::Submit {
                title: draft.title.clone(),
                starts_at: draft.start,
                ends_at: draft.end,
            };
            self.create.draft = Some(draft);
            intent
        };
        self.set_create_saving(true, cx);
        cx.emit(CalendarIntent::Create(intent));
    }

    /// Рисует штатную кнопку открытия формы.
    pub(super) fn create_entry(&self, palette: Palette, cx: &Context<Self>) -> gpui::Stateful<Div> {
        let target = cx.weak_entity();
        let mut button = Button::new(
            "calendar-create-event",
            self.state.language.tr("calendar.create_event"),
        );
        button.disabled = !self.create.available;
        button
            .render(palette, Some(&self.create_focus), move |window, app| {
                let _ = target.update(app, |view, cx| view.open_create(window, cx));
            })
            .w_full()
            .h(px(40.))
            .rounded(px(8.))
            .debug_selector(|| "calendar-create-event".into())
    }

    /// Удерживает фокус в диалоге и возвращает его после отключения кнопок.
    pub(super) fn update_create_focus(&mut self, window: &mut Window) {
        if std::mem::take(&mut self.create.focus_after_update) {
            let focus = if self.create.fields.is_none() {
                &self.create_focus
            } else if self.create.saving || !self.create.available {
                &self.create_region
            } else {
                &self.create_submit_focus
            };
            window.focus(focus);
        }
    }

    /// Обрабатывает Escape и обходит только элементы открытого диалога.
    fn handle_create_key(
        &mut self,
        event: &gpui::KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let modifiers = event.keystroke.modifiers;
        if modifiers.control || modifiers.alt || modifiers.platform {
            return;
        }
        match event.keystroke.key.as_str() {
            "escape" if !modifiers.shift => self.close_create(window, cx),
            "tab" if self.create.saving => window.focus(&self.create_region),
            "tab" if modifiers.shift => {
                window.focus_prev();
                if !self.create_region.contains_focused(window, cx) {
                    window.focus(&self.create_region_end);
                    window.focus_prev();
                }
            }
            "tab" => {
                window.focus_next();
                if !self.create_region.contains_focused(window, cx) {
                    window.focus(&self.create_region);
                    window.focus_next();
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    /// Рисует модальный диалог с полями и действиями.
    pub(super) fn render_create(
        &self,
        palette: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let fields = self.create.fields.as_ref()?;
        let tr = |key| self.state.language.tr(key);
        let field = |key, entry: gpui::AnyElement| {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(label(palette, TextRole::Caption, tr(key)))
                .child(entry)
        };
        let locked =
            |value: SharedString| label(palette, TextRole::Label, value).into_any_element();
        let body = if let Some(draft) = &self.create.draft {
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(field(
                    "calendar.create_title",
                    locked(draft.title.clone().into()),
                ))
                .child(field(
                    "calendar.create_start",
                    locked(draft.start.format("%Y-%m-%d %H:%M").to_string().into()),
                ))
                .child(field(
                    "calendar.create_end",
                    locked(draft.end.format("%Y-%m-%d %H:%M").to_string().into()),
                ))
        } else {
            div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(field(
                    "calendar.create_title",
                    fields.title.clone().into_any_element(),
                ))
                .child(field(
                    "calendar.create_start",
                    fields.start.clone().into_any_element(),
                ))
                .child(field(
                    "calendar.create_end",
                    fields.end.clone().into_any_element(),
                ))
        };
        let notice = self.create.notice.map(|key| {
            label(palette, TextRole::Caption, tr(key))
                .text_color(palette.danger)
                .debug_selector(|| "calendar-create-problem".into())
        });
        let close = cx.weak_entity();
        let mut cancel = Button::new("calendar-create-cancel", tr("calendar.create_cancel"));
        cancel.appearance = ButtonAppearance::Neutral;
        cancel.disabled = self.create.saving;
        let submit_label = if self.create.saving {
            "calendar.create_saving"
        } else if self.create.draft.is_some() {
            "calendar.create_retry"
        } else {
            "calendar.create_submit"
        };
        let target = cx.weak_entity();
        let mut submit = Button::new("calendar-create-submit", tr(submit_label));
        submit.disabled = self.create.saving || !self.create.available;
        let actions = div()
            .flex()
            .flex_wrap()
            .justify_end()
            .gap(px(8.))
            .child(cancel.render(
                palette,
                Some(&self.create_cancel_focus),
                move |window, app| {
                    let _ = close.update(app, |view, cx| view.close_create(window, cx));
                },
            ))
            .child(
                submit
                    .render(palette, Some(&self.create_submit_focus), move |_, app| {
                        let _ = target.update(app, |view, cx| view.submit_create(cx));
                    })
                    .debug_selector(|| "calendar-create-submit".into()),
            );
        // Ошибка остаётся над кнопками, пока прокручиваются календарные поля.
        let footer = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(notice)
            .child(actions);
        Some(
            div()
                .id("calendar-create-overlay")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .p(px(12.))
                .bg(gpui::black().opacity(0.28))
                .occlude()
                .child(
                    dialog_card(
                        "calendar-create-form",
                        tr("calendar.create_heading"),
                        body,
                        footer,
                        palette,
                        window,
                    )
                    .max_h_full()
                    .track_focus(&self.create_region)
                    .tab_group()
                    .capture_key_down(cx.listener(Self::handle_create_key))
                    .child(
                        div()
                            .id("calendar-create-end-of-dialog")
                            .absolute()
                            .track_focus(&self.create_region_end),
                    ),
                ),
        )
    }
}

/// Проверяет название и реальный порядок моментов с учётом часового пояса.
fn validate(
    title: &str,
    start: Option<NaiveDateTime>,
    end: Option<NaiveDateTime>,
) -> Result<Draft, &'static str> {
    let title = title.trim();
    if title.is_empty() || title.chars().count() > 1024 {
        return Err("calendar.create_invalid_title");
    }
    let valid_time = "calendar.create_invalid_time";
    let (Some(start), Some(end)) = (start, end) else {
        return Err(valid_time);
    };
    let start_utc = local_datetime_to_utc(start).ok_or(valid_time)?;
    let end_utc = local_datetime_to_utc(end).ok_or(valid_time)?;
    if end_utc > start_utc {
        return Ok(Draft {
            title: title.into(),
            start,
            end,
        });
    }
    Err("calendar.create_invalid_order")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Пустое название, пропущенная дата и обратный порядок оставляют форму открытой.
    #[test]
    fn rejects_invalid_create_fields() {
        let date = NaiveDate::from_ymd_opt(2026, 12, 12).unwrap();
        let morning = date.and_hms_opt(9, 0, 0);
        let evening = date.and_hms_opt(18, 0, 0);
        assert_eq!(
            validate(" ", morning, evening).err(),
            Some("calendar.create_invalid_title")
        );
        assert_eq!(
            validate(&"я".repeat(1025), morning, evening).err(),
            Some("calendar.create_invalid_title")
        );
        assert_eq!(
            validate("Событие", morning, None).err(),
            Some("calendar.create_invalid_time")
        );
        assert_eq!(
            validate("Событие", evening, morning).err(),
            Some("calendar.create_invalid_order")
        );
        assert_eq!(
            validate(" Событие ", morning, evening).unwrap().title,
            "Событие"
        );
    }
}

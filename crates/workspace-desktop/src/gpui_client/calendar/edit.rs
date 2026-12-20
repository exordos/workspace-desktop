//! Форма создания календаря и изменения события с выбором внутреннего календаря.
//! Экран отправляет владельцу данные после проверки локального ввода.

use super::*;
use crate::gpui_client::ui::{
    ButtonAppearance, DateTimePicker, TextInput, TimePrecision, dialog_card,
};
use gpui::Window;

/// Действие формы для владельца календаря.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CalendarEditIntent {
    Calendar(String), // Название нового календаря.
    Event {
        id: Uuid,
        calendar_id: Option<Uuid>,
        title: Option<String>,
        start: Option<NaiveDateTime>,
        end: Option<NaiveDateTime>,
    }, // Изменение события.
}

/// Поля открытой формы.
pub(super) struct Editor {
    event: Option<CalendarEvent>,          // None при создании календаря.
    title: Entity<TextInput>,              // Название календаря или события.
    start: Option<Entity<DateTimePicker>>, // Начало события.
    end: Option<Entity<DateTimePicker>>,   // Конец события.
    destinations: Vec<(Uuid, String)>,     // Доступные для записи календари.
    destination: usize,                    // Индекс выбранного календаря.
    saving: bool,                          // Запрос выполняется.
    moved: bool,                           // Перенос уже подтверждён перед отказом изменения полей.
    failed: bool,                          // Последняя операция не завершилась успешно.
}

impl CalendarView {
    /// Показывает кнопку создания внутреннего календаря.
    pub(super) fn new_calendar_entry(
        &self,
        palette: Palette,
        cx: &Context<Self>,
    ) -> gpui::Stateful<Div> {
        let target = cx.weak_entity();
        Button::new(
            "calendar-new-calendar",
            self.state.language.tr("calendar.new_calendar"),
        )
        .render(palette, None, move |window, app| {
            let _ = target.update(app, |view, cx| view.open_editor(None, window, cx));
        })
        .w_full()
    }

    /// Показывает редактирование только для доступного календаря.
    pub(super) fn edit_event_entry(
        &self,
        event: Option<&CalendarEvent>,
        palette: Palette,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let event = event?.clone();
        if !self
            .state
            .calendars
            .iter()
            .any(|c| c.id == event.calendar_id && c.writable)
        {
            return None;
        }
        let target = cx.weak_entity();
        Some(
            Button::new(
                "calendar-edit-event",
                self.state.language.tr("calendar.edit_event"),
            )
            .render(palette, None, move |window, app| {
                let _ = target.update(app, |view, cx| {
                    view.open_editor(Some(event.clone()), window, cx)
                });
            }),
        )
    }

    /// Заполняет форму текущими полями события или пустым названием календаря.
    fn open_editor(
        &mut self,
        event: Option<CalendarEvent>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.editor.is_some() {
            return;
        }
        let title = cx.new(|cx| {
            let mut field = TextInput::new("calendar-edit-title", "", false, cx);
            field.set_text(event.as_ref().map_or("", |e| e.title.as_str()), cx);
            field
        });
        let options = PickerOptions {
            language: self.state.language,
            ..Default::default()
        };
        let start = event.as_ref().map(|e| {
            cx.new(|cx| {
                DateTimePicker::new(
                    Some(e.starts_at),
                    self.state.today,
                    TimePrecision::Minutes,
                    options,
                    window,
                    cx,
                )
            })
        });
        let end = event.as_ref().map(|e| {
            cx.new(|cx| {
                DateTimePicker::new(
                    Some(e.ends_at),
                    self.state.today,
                    TimePrecision::Minutes,
                    options,
                    window,
                    cx,
                )
            })
        });
        let destinations: Vec<_> = self
            .state
            .calendars
            .iter()
            .filter(|c| c.writable)
            .map(|c| (c.id, c.name.clone()))
            .collect();
        let destination = event
            .as_ref()
            .and_then(|e| destinations.iter().position(|(id, _)| *id == e.calendar_id))
            .unwrap_or(0);
        title.read(cx).focus(window);
        self.edit_notice = None;
        self.editor = Some(Editor {
            event,
            title,
            start,
            end,
            destinations,
            destination,
            saving: false,
            moved: false,
            failed: false,
        });
        cx.notify();
    }

    /// Завершает запрос, сохраняя поля при известном отказе.
    pub fn finish_editor(&mut self, success: bool, cx: &mut Context<Self>) {
        if success {
            self.editor = None;
        } else if let Some(editor) = &mut self.editor {
            editor.saving = false;
            editor.failed = true;
        }
        cx.notify();
    }

    /// Сохраняет ввод после отказа, отмечая уже подтверждённый перенос.
    pub(in crate::gpui_client) fn edit_rejected(
        &mut self,
        moved: Option<Uuid>,
        cx: &mut Context<Self>,
    ) {
        if let Some(editor) = &mut self.editor {
            if let Some(id) = moved {
                if let Some(event) = &mut editor.event {
                    event.calendar_id = id;
                }
            }
            editor.saving = false;
            editor.failed = true;
            editor.moved = moved.is_some();
        }
        cx.notify();
    }

    /// Показывает предупреждение после неподтверждённой записи.
    pub(in crate::gpui_client) fn edit_unconfirmed(&mut self, cx: &mut Context<Self>) {
        self.editor = None;
        self.edit_notice = Some("calendar.edit_unconfirmed");
        cx.notify();
    }

    /// Передаёт проверенный ввод владельцу страницы.
    fn submit_editor(&mut self, cx: &mut Context<Self>) {
        let Some(editor) = &mut self.editor else {
            return;
        };
        if editor.saving {
            return;
        }
        let title = editor.title.read(cx).text().trim().to_owned();
        if title.is_empty() || title.chars().count() > 256 && editor.event.is_none() {
            editor.failed = true;
            cx.notify();
            return;
        }
        let intent = if let Some(event) = &editor.event {
            let Some((calendar_id, _)) = editor.destinations.get(editor.destination) else {
                return;
            };
            let (Some(start), Some(end)) = (
                editor
                    .start
                    .as_ref()
                    .and_then(|p| p.read(cx).value_for_confirmation(cx)),
                editor
                    .end
                    .as_ref()
                    .and_then(|p| p.read(cx).value_for_confirmation(cx)),
            ) else {
                editor.failed = true;
                cx.notify();
                return;
            };
            if start >= end || title.chars().count() > 1024 {
                editor.failed = true;
                cx.notify();
                return;
            }
            event_changes(event, *calendar_id, title, start, end)
        } else {
            CalendarEditIntent::Calendar(title)
        };
        editor.saving = true;
        editor.failed = false;
        cx.emit(CalendarIntent::Edit(intent));
        cx.notify();
    }

    /// Рисует форму с выбором календаря и действиями.
    pub(super) fn render_editor(
        &self,
        palette: Palette,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<Div>> {
        let editor = self.editor.as_ref()?;
        let tr = |key| self.state.language.tr(key);
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(editor.title.clone());
        if let Some(start) = &editor.start {
            body = body
                .child(label(
                    palette,
                    TextRole::Caption,
                    tr("calendar.create_start"),
                ))
                .child(start.clone());
        }
        if let Some(end) = &editor.end {
            body = body
                .child(label(palette, TextRole::Caption, tr("calendar.create_end")))
                .child(end.clone());
        }
        if editor.event.is_some() {
            if let Some((_, name)) = editor.destinations.get(editor.destination) {
                let target = cx.weak_entity();
                body = body.child(
                    Button::new("calendar-edit-destination", name.clone()).render(
                        palette,
                        None,
                        move |_, app| {
                            let _ = target.update(app, |view, cx| {
                                if let Some(editor) = &mut view.editor {
                                    if !editor.saving && !editor.destinations.is_empty() {
                                        editor.destination =
                                            (editor.destination + 1) % editor.destinations.len();
                                        cx.notify();
                                    }
                                }
                            });
                        },
                    ),
                );
            }
        }
        if editor.failed {
            body = body.child(
                label(
                    palette,
                    TextRole::Caption,
                    tr(if editor.moved {
                        "calendar.edit_moved"
                    } else {
                        "calendar.create_failed"
                    }),
                )
                .text_color(palette.danger),
            );
        }
        let close = cx.weak_entity();
        let submit = cx.weak_entity();
        let mut cancel = Button::new("calendar-edit-cancel", tr("calendar.create_cancel"));
        cancel.appearance = ButtonAppearance::Neutral;
        cancel.disabled = editor.saving;
        let mut save = Button::new("calendar-edit-submit", tr("calendar.create_submit"));
        save.disabled = editor.saving;
        let footer = div()
            .flex()
            .justify_end()
            .gap(px(8.))
            .child(cancel.render(palette, None, move |_, app| {
                let _ = close.update(app, |view, cx| {
                    view.editor = None;
                    cx.notify();
                });
            }))
            .child(save.render(palette, None, move |_, app| {
                let _ = submit.update(app, |view, cx| view.submit_editor(cx));
            }));
        Some(
            div()
                .id("calendar-editor-overlay")
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .bg(gpui::black().opacity(0.28))
                .occlude()
                .child(dialog_card(
                    "calendar-editor",
                    tr(if editor.event.is_some() {
                        "calendar.edit_event"
                    } else {
                        "calendar.new_calendar"
                    }),
                    body,
                    footer,
                    palette,
                    window,
                )),
        )
    }
}

/// Передаёт только изменённые пользователем поля относительно открытой карточки.
fn event_changes(
    event: &CalendarEvent,
    calendar_id: Uuid,
    title: String,
    start: NaiveDateTime,
    end: NaiveDateTime,
) -> CalendarEditIntent {
    CalendarEditIntent::Event {
        id: event.id,
        calendar_id: (calendar_id != event.calendar_id).then_some(calendar_id),
        title: (title != event.title).then_some(title),
        start: (start != event.starts_at).then_some(start),
        end: (end != event.ends_at).then_some(end),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Перенос не отправляет старые поля, если другой клиент уже изменил событие.
    #[test]
    fn move_only_does_not_send_opening_snapshot() {
        let start = NaiveDate::from_ymd_opt(2026, 1, 1)
            .unwrap()
            .and_hms_opt(10, 0, 0)
            .unwrap();
        let end = start + Duration::hours(1);
        let event = CalendarEvent {
            id: Uuid::from_u128(1),
            calendar_id: Uuid::from_u128(2),
            title: "Старое".into(),
            starts_at: start,
            ends_at: end,
            description: None,
            location: None,
        };
        assert_eq!(
            event_changes(&event, Uuid::from_u128(3), event.title.clone(), start, end),
            CalendarEditIntent::Event {
                id: event.id,
                calendar_id: Some(Uuid::from_u128(3)),
                title: None,
                start: None,
                end: None
            }
        );
    }
}

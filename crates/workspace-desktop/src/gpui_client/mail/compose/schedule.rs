//! Показывает выбор местной даты и времени для демонстрационного черновика.

use super::*;

impl MailCompose {
    /// Собирает форму выбора и подтверждённое время без отправки письма.
    pub(super) fn render_schedule(&self, palette: Palette, cx: &mut Context<Self>) -> gpui::Div {
        let target = cx.entity().downgrade();
        let mut frame = div().flex().flex_col();
        if self.options && self.picker.is_none() {
            let open = target.clone();
            frame = frame.child(
                Button::new(
                    "mail-compose-schedule",
                    self.language.tr("mail.compose.schedule"),
                )
                .render(palette, None, move |window, app| {
                    let _ = open.update(app, |view, cx| {
                        let now = crate::platform::message_time::current_local_datetime();
                        let language = view.language;
                        let picker = cx.new(|cx| {
                            DateTimePicker::new(
                                Some(now),
                                now.date(),
                                TimePrecision::Minutes,
                                PickerOptions {
                                    language,
                                    ..PickerOptions::default()
                                },
                                window,
                                cx,
                            )
                        });
                        picker.read(cx).focus_date(window, cx);
                        view.picker = Some(picker);
                        cx.notify();
                    });
                })
                .debug_selector(|| "mail-compose-schedule".into()),
            );
        }
        if let Some(picker) = &self.picker {
            let confirm = target.clone();
            frame = frame.child(picker.clone()).child(
                Button::new(
                    "mail-compose-schedule-confirm",
                    self.language.tr("mail.compose.scheduleConfirm"),
                )
                .render(palette, None, move |window, app| {
                    let _ = confirm.update(app, |view, cx| {
                        view.scheduled = view
                            .picker
                            .as_ref()
                            .and_then(|picker| picker.read(cx).value());
                        view.picker = None;
                        view.options = false;
                        view.inputs[0].read(cx).focus(window);
                        cx.notify();
                    });
                }),
            );
        }
        if let Some(time) = self.scheduled {
            frame = frame.child(label(
                palette,
                TextRole::Label,
                format!(
                    "{}: {}",
                    self.language.tr("mail.compose.scheduled"),
                    time.format("%Y-%m-%d %H:%M")
                ),
            ));
        }
        frame
    }
}

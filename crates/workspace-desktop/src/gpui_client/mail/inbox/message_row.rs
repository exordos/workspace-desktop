//! Рисует строку письма и передаёт её открытие владельцу списка.

use super::*;

/// Возвращает строку с состояниями непрочитанного, избранного и выбора.
pub(super) fn render_message_row(
    entity: &Entity<MailInbox>,
    state: &MailInbox,
    sample: &Sample,
    palette: Palette,
) -> impl IntoElement {
    let id = sample.request.id;
    let view = entity.clone();
    let keyboard_view = entity.clone();
    let mut row = Button::new(gpui::SharedString::from(format!("mail-message-{id}")), "");
    row.appearance = ButtonAppearance::Ghost;
    let checked = state.selected.contains(id);
    let mut avatar =
        Avatar::from_initials(sample.request.sender.chars().take(1).collect::<String>());
    avatar.size = AvatarSize::Small;
    let content = div()
        .flex()
        .items_center()
        .gap(px(12.))
        .w_full()
        .min_w_0()
        .text_color(palette.text)
        .when(sample.unread, |row| {
            row.font_weight(gpui::FontWeight::SEMIBOLD)
        })
        .when(state.selecting, |r| {
            r.child(Checkbox::square(
                gpui::SharedString::from(format!("mail-check-{id}")),
                checked,
                palette,
                Motion::from_preference(false),
            ))
        })
        .child(
            div()
                .size(px(8.))
                .flex_none()
                .rounded_full()
                .when(sample.unread, |dot| dot.bg(palette.unread)),
        )
        .child(avatar.render(palette))
        .child(
            div()
                .w(px(260.))
                .min_w(px(150.))
                .flex_shrink()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(sample.request.sender.clone()),
                )
                .when(sample.starred, |row| {
                    row.child(Icon::MailStar.element(px(28.), palette.icon))
                })
                .when_some(sample.thread_count, |row, count| {
                    row.child(
                        div()
                            .size(px(24.))
                            .rounded_full()
                            .bg(palette.card_selected)
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(px(14.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(palette.text)
                            .child(count.to_string()),
                    )
                }),
        )
        .child(
            div()
                .flex_shrink()
                .min_w_0()
                .max_w(px(260.))
                .overflow_hidden()
                .whitespace_nowrap()
                .child(sample.request.subject.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .text_color(palette.text_secondary)
                .child(sample.request.preview.clone()),
        )
        .child(
            div()
                .flex_none()
                .text_color(palette.text_secondary)
                .child(sample.request.time.clone()),
        );
    row.render(palette, Some(&state.row_focus[id]), move |_, app| {
        view.update(app, |this, cx| this.activate_message(id, cx));
    })
    // Открываем письмо при нажатии и не даём общему контролу повторить клик при отпускании.
    .on_key_down(move |event: &gpui::KeyDownEvent, _, app| {
        if !event.is_held
            && !event.keystroke.modifiers.modified()
            && matches!(event.keystroke.key.as_str(), "enter" | "space")
        {
            app.stop_propagation();
            keyboard_view.update(app, |this, cx| this.activate_message(id, cx));
        }
    })
    .capture_key_up(move |event: &gpui::KeyUpEvent, _, app| {
        if !event.keystroke.modifiers.modified()
            && matches!(event.keystroke.key.as_str(), "enter" | "space")
        {
            app.stop_propagation();
        }
    })
    .h(px(48.))
    .flex_none()
    .w_full()
    .justify_start()
    .relative()
    .child(
        div()
            .absolute()
            .bottom_0()
            .left_0()
            .right_0()
            .h(px(1.))
            .bg(gpui::white().opacity(0.1)),
    )
    .when(checked, |b| b.bg(palette.card_selected))
    .debug_selector(move || format!("mail-row-{id}").into())
    .child(content)
}

//! Рисует общую строку письма и передаёт её открытие владельцу списка.

use super::*;

/// Данные и фокус, по которым список строит видимую строку.
pub(in crate::gpui_client::mail) struct RowView<'a> {
    pub id: String,                  // UUID письма или стабильный ID примера.
    pub sender: &'a str,             // Имя или адрес отправителя.
    pub subject: &'a str,            // Заголовок письма.
    pub preview: &'a str,            // Короткий текст письма.
    pub time: &'a str,               // Время на шкале текущего окна.
    pub unread: bool,                // Письмо ещё не прочитано.
    pub starred: bool,               // Письмо со звёздочкой.
    pub check: Option<bool>,         // None скрывает выбор строки.
    pub thread_count: Option<usize>, // Число писем в подтверждённой цепочке или None.
    pub focus: &'a FocusHandle,      // Фокус строки для обхода с клавиатуры.
}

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
    render_row(
        palette,
        RowView {
            id: id.to_owned(),
            sender: &sample.request.sender,
            subject: &sample.request.subject,
            preview: &sample.request.preview,
            time: &sample.request.time,
            unread: sample.unread,
            starred: sample.starred,
            check: state.selecting.then(|| state.selected.contains(id)),
            thread_count: sample.thread_count,
            focus: &state.row_focus[id],
        },
        move |app| view.update(app, |this, cx| this.activate_message(id, cx)),
    )
    // Галерея показывает результат при нажатии и подавляет повтор при отпускании.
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
}

/// Рисует общую строку письма и передаёт активацию экрану списка.
pub(in crate::gpui_client::mail) fn render_row(
    palette: Palette,
    view: RowView<'_>,
    activate: impl Fn(&mut App) + 'static,
) -> gpui::Stateful<Div> {
    let id = gpui::SharedString::from(view.id);
    let mut row = Button::new(gpui::SharedString::from(format!("mail-message-{id}")), "");
    row.appearance = ButtonAppearance::Ghost;
    let mut avatar = Avatar::from_initials(view.sender.chars().take(1).collect::<String>());
    avatar.size = AvatarSize::Small;
    let sender_id = id.clone();
    let subject_id = id.clone();
    let time_id = id.clone();
    let weight = if view.unread {
        gpui::FontWeight::SEMIBOLD
    } else {
        gpui::FontWeight::NORMAL
    };
    let sender = div()
        .w(px(260.))
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .debug_selector(move || format!("mail-row-sender-{sender_id}").into())
                .flex_1()
                .min_w_0()
                .truncate()
                .font_weight(weight)
                .child(view.sender.to_owned()),
        )
        .when(view.starred, |row| {
            row.child(
                div()
                    .flex_none()
                    .child(Icon::MailStar.element(px(28.), palette.icon)),
            )
        })
        .when_some(view.thread_count, |row, count| {
            row.child(
                div()
                    .flex_none()
                    .min_w(px(25.))
                    .h(px(25.))
                    .px(px(5.))
                    .rounded_full()
                    .bg(palette.card_selected)
                    .flex()
                    .items_center()
                    .justify_center()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(count.to_string()),
            )
        });
    let copy = div()
        .flex_1()
        .min_w(px(64.))
        .flex()
        .items_center()
        .gap(px(8.))
        .child(
            div()
                .debug_selector(move || format!("mail-row-subject-{subject_id}").into())
                .min_w_0()
                .max_w(px(260.))
                .truncate()
                .font_weight(weight)
                .child(view.subject.to_owned()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(palette.text_secondary)
                .child(view.preview.to_owned()),
        );
    let content = div()
        .flex()
        .items_center()
        .gap(px(12.))
        .w_full()
        .min_w_0()
        .text_size(px(14.))
        .line_height(px(17.))
        .text_color(palette.text)
        .when_some(view.check, |r, checked| {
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
                .when(view.unread, |dot| dot.bg(palette.unread)),
        )
        .child(avatar.render(palette))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(sender)
                .child(copy)
                .child(
                    div()
                        .debug_selector(move || format!("mail-row-time-{time_id}").into())
                        .flex_none()
                        .max_w(px(72.))
                        .truncate()
                        .text_color(palette.text_muted)
                        .child(view.time.to_owned()),
                ),
        );
    // Клавиатура активирует рабочую строку после отпускания, до перехода фокуса на Back.
    row.render(palette, Some(view.focus), move |_, app| activate(app))
        .h(px(48.))
        .flex_none()
        .w_full()
        .px(px(11.))
        .justify_start()
        .relative()
        .when(view.check != Some(true), |row| {
            row.child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(1.))
                    .bg(palette.text.opacity(0.1)),
            )
        })
        .when(view.check == Some(true), |b| b.bg(palette.card))
        .debug_selector(move || format!("mail-row-{id}").into())
        .child(content)
}

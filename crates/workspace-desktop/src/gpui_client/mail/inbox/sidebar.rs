//! Рисует почтовую область и связывает её действия с локальным состоянием.

use super::*;
use crate::gpui_client::ui::sidebar_item;

/// Держит значок папки в постоянном слоте, а счётчик у правого края.
fn folder_content(
    palette: Palette,
    icon: Icon,
    icon_color: gpui::Hsla,
    title: gpui::SharedString,
    count: u64,
) -> Div {
    sidebar_item(
        div()
            .debug_selector(|| "mail-folder-icon".into())
            .child(icon.element(px(28.), icon_color)),
        div()
            .debug_selector(|| "mail-folder-title".into())
            .flex_1()
            .text_size(px(14.))
            .truncate()
            .child(title),
        px(8.),
    )
    .when(count > 0, |row| {
        row.child(
            div()
                .debug_selector(|| "mail-folder-count".into())
                .flex_none()
                .px(px(4.))
                .h(px(17.))
                .text_size(px(14.))
                .line_height(px(17.))
                .rounded_full()
                .bg(palette.unread)
                .text_color(gpui::rgb(0xffffff))
                .child(count.to_string()),
        )
    })
}

/// Данные одной строки папки, общие для галереи и рабочей почты.
pub(in crate::gpui_client::mail) struct FolderView<'a> {
    pub id: String,             // Стабильный ID строки и кнопки.
    pub title: &'a str,         // Имя папки.
    pub icon: Icon,             // Значок её назначения.
    pub unread: u64,            // Счётчик непрочитанных писем в папке.
    pub selected: bool,         // Список этой папки сейчас открыт.
    pub trash: bool,            // Значок корзины получает предупреждающий цвет.
    pub focus: &'a FocusHandle, // Фокус для активации с клавиатуры.
}

/// Рисует папку и передаёт её выбор владельцу экрана.
pub(in crate::gpui_client::mail) fn render_folder(
    palette: Palette,
    folder: FolderView<'_>,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let mut button = Button::new(gpui::SharedString::from(folder.id.clone()), "");
    button.appearance = ButtonAppearance::Ghost;
    button
        .render(palette, Some(folder.focus), activate)
        .debug_selector(move || folder.id.clone().into())
        .w_full()
        .h(px(42.))
        .justify_start()
        .px(px(12.))
        .child(folder_content(
            palette,
            folder.icon,
            if folder.trash {
                palette.unread
            } else {
                palette.icon
            },
            folder.title.to_owned().into(),
            folder.unread,
        ))
        .when(folder.selected, |button| button.bg(palette.card_selected))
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
}

/// Данные заголовка раскрываемой группы почтового ящика.
pub(in crate::gpui_client::mail) struct MailboxView<'a> {
    pub id: gpui::ElementId,    // Ключ раскрываемой группы в текущей панели.
    pub title: &'a str,         // Адрес ящика или имя группы.
    pub initial: String,        // Буква аватара ящика.
    pub unread: u64,            // Сумма видимых счётчиков в группе.
    pub expanded: bool,         // Показаны папки этого ящика.
    pub focus: &'a FocusHandle, // Фокус заголовка для клавиатуры.
    pub color_index: usize,     // Позиция для выбора цвета аватара.
}

/// Рисует общую строку раскрытия почтового ящика.
pub(in crate::gpui_client::mail) fn render_mailbox(
    palette: Palette,
    mailbox: MailboxView<'_>,
    toggle: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let mut heading = Button::new(mailbox.id, "");
    heading.appearance = ButtonAppearance::Ghost;
    let mut avatar = Avatar::from_initials(mailbox.initial);
    avatar.size = AvatarSize::Small;
    heading
        .render(palette, Some(mailbox.focus), toggle)
        .debug_selector(|| "mail-mailbox-toggle".into())
        .w_full()
        .h(px(28.))
        .px(px(12.))
        .justify_start()
        .gap(px(8.))
        .child(
            if mailbox.expanded {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            }
            .element(px(20.), palette.icon),
        )
        .child(div().flex_none().child(avatar.render_at(
            palette,
            px(28.),
            gpui::rgb([0x8d6dff, 0xff8438, 0x23a6d5, 0x26c038][mailbox.color_index % 4]).into(),
        )))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(14.))
                .child(mailbox.title.to_owned()),
        )
        .when(mailbox.unread > 0, |row| {
            row.child(
                div()
                    .flex_none()
                    .px(px(4.))
                    .rounded_full()
                    .bg(palette.unread)
                    .text_color(gpui::white())
                    .h(px(17.))
                    .line_height(px(17.))
                    .text_size(px(14.))
                    .child(mailbox.unread.to_string()),
            )
        })
}

/// Собирает фон и вертикальный поток общей боковой панели почты.
pub(in crate::gpui_client::mail) fn sidebar_panel(palette: Palette) -> gpui::Stateful<Div> {
    div()
        .id("mail-sidebar")
        .debug_selector(|| "mail-sidebar".into())
        .w_full()
        .h_full()
        .flex_none()
        .flex()
        .flex_col()
        .gap(px(20.))
        .p(px(8.))
        .pt(px(20.))
        .rounded(px(9.))
        .bg(palette.surface)
}

/// Создаёт прокручиваемую область групп почтовых ящиков.
pub(in crate::gpui_client::mail) fn mailbox_groups() -> gpui::Stateful<Div> {
    div()
        .id("mail-folders-scroll")
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .flex()
        .flex_col()
        .gap(px(16.))
}

/// Размещает имя папки и кнопку сохранения в одной строке.
pub(in crate::gpui_client::mail) fn folder_form(
    field: impl IntoElement,
    save: impl IntoElement,
) -> Div {
    div()
        .debug_selector(|| "mail-folder-create-form".into())
        .flex()
        .gap(px(4.))
        .child(div().flex_1().min_w_0().child(field))
        .child(save)
}

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use super::*;
    use crate::gpui_client::ui::ThemeMode;
    use gpui::{Render, TestAppContext, size};

    /// Показывает настоящую строку папки с заданным счётчиком и шириной.
    struct FolderRow {
        count: u64, // Число непрочитанных писем.
        width: f32, // Ширина строки в пикселях.
    }

    impl Render for FolderRow {
        /// Размещает строку в ограниченном контейнере.
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let palette = Palette::for_mode(ThemeMode::Dark);
            div().w(px(self.width)).child(folder_content(
                palette,
                Icon::MailInbox,
                palette.icon,
                "Очень длинное название почтовой папки".into(),
                self.count,
            ))
        }
    }

    /// Счётчик не сдвигает название и остаётся у края даже в узкой строке.
    #[gpui::test]
    fn folder_slots_remain_stable(cx: &mut TestAppContext) {
        for width in [180., 100.] {
            for count in [0, 1, 1234] {
                let (_, ui) = cx.add_window_view(|_, _| FolderRow { count, width });
                ui.simulate_resize(size(px(300.), px(100.)));
                ui.run_until_parked();
                let icon = ui.debug_bounds("mail-folder-icon").unwrap();
                let title = ui.debug_bounds("mail-folder-title").unwrap();
                assert_eq!(icon.size.width, px(28.));
                assert_eq!(title.left() - icon.right(), px(8.));
                if count > 0 {
                    let badge = ui.debug_bounds("mail-folder-count").unwrap();
                    assert_eq!(badge.right() - icon.left(), px(width));
                    assert!(title.right() <= badge.left());
                } else {
                    assert!(title.right() - icon.left() <= px(width));
                }
            }
        }
    }
}

impl MailInbox {
    /// Строит боковую панель, которую оболочка размещает рядом со списком.
    pub(in crate::gpui_client::mail) fn render_sidebar(
        entity: &Entity<Self>,
        palette: Palette,
        _window: &mut Window,
        app: &mut App,
    ) -> Div {
        let state = entity.read(app);
        let language = state.language;
        let mut compose = Button::new("mail-compose", language.tr("mail.inbox.compose"));
        compose.appearance = ButtonAppearance::Primary;
        compose.icon = Some(Icon::Add);
        let view = entity.clone();
        let escape_view = entity.clone();
        let mut panel = sidebar_panel(palette)
            .on_key_down(move |event: &gpui::KeyDownEvent, _, app| {
                if event.keystroke.key == "escape" {
                    escape_view.update(app, |this, cx| {
                        this.creating_for = None;
                        this.folder_input.update(cx, |input, cx| input.clear(cx));
                        cx.notify();
                    });
                }
            })
            .child(
                compose
                    .render(palette, Some(&state.compose_focus), move |_, app| {
                        view.update(app, |_, cx| cx.emit(MailInboxEvent::Compose));
                    })
                    .debug_selector(|| "mail-compose".into())
                    .h(px(40.))
                    .w_full(),
            );
        let mut groups = mailbox_groups();
        for mailbox in 0..4 {
            let view = entity.clone();
            let mut group = div().w_full().flex().flex_col().gap(px(8.));
            let count = state
                .samples
                .iter()
                .filter(|sample| sample.mailbox == mailbox && sample.unread)
                .count();
            group = group.child(render_mailbox(
                palette,
                MailboxView {
                    id: ("mail-box", mailbox).into(),
                    title: [
                        "exordos.general@gmail.com",
                        "workspace@example.com",
                        "projects@example.com",
                        "personal@example.com",
                    ][mailbox],
                    initial: ["E", "W", "P", "P"][mailbox].into(),
                    unread: count as u64,
                    expanded: state.expanded[mailbox],
                    focus: &state.mailbox_focus[mailbox],
                    color_index: mailbox,
                },
                move |_, app| {
                    view.update(app, |this, cx| {
                        this.expanded[mailbox] = !this.expanded[mailbox];
                        cx.notify();
                    })
                },
            ));
            if state.expanded[mailbox] {
                let mut folders = div().flex().flex_col().w_full();
                for (folder, item) in state.folders[mailbox].iter().enumerate() {
                    let view = entity.clone();
                    let selected = state.mailbox == mailbox && state.folder == folder;
                    let count = state
                        .samples
                        .iter()
                        .filter(|sample| {
                            sample.mailbox == mailbox
                                && sample.unread
                                && if folder == 1 {
                                    sample.starred
                                } else {
                                    sample.folder == folder
                                }
                        })
                        .count();
                    folders = folders.child(render_folder(
                        palette,
                        FolderView {
                            id: format!("mail-folder-{mailbox}-{folder}"),
                            title: &item.title,
                            icon: item.icon,
                            unread: count as u64,
                            selected,
                            trash: folder == 6,
                            focus: &item.focus,
                        },
                        move |_, app| {
                            view.update(app, |this, cx| {
                                this.select_folder(mailbox, folder, cx);
                            })
                        },
                    ));
                }
                group = group.child(folders);
                let view = entity.clone();
                let mut add = Button::new(
                    ("mail-add-folder", mailbox),
                    language.tr("mail.inbox.addFolder"),
                );
                add.appearance = ButtonAppearance::Ghost;
                add.icon = Some(Icon::Add);
                if state.creating_for == Some(mailbox) {
                    let view = entity.clone();
                    let mut save =
                        Button::new("mail-save-folder", language.tr("mail.inbox.create"));
                    save.appearance = ButtonAppearance::Primary;
                    group = group.child(folder_form(
                        state.folder_input.clone(),
                        save.render(palette, Some(&state.save_focus), move |_, app| {
                            view.update(app, |this, cx| this.create_folder(cx));
                        }),
                    ));
                }
                group = group.child(
                    add.render(
                        palette,
                        Some(&state.add_focus[mailbox]),
                        move |window, app| {
                            view.update(app, |this, cx| {
                                if this.creating_for != Some(mailbox) {
                                    this.folder_input.update(cx, |input, cx| input.clear(cx));
                                }
                                this.creating_for = Some(mailbox);
                                this.folder_input.update(cx, |input, _| input.focus(window));
                                cx.notify();
                            });
                        },
                    )
                    .debug_selector(move || format!("mail-add-folder-{mailbox}").into())
                    .w_full()
                    .h(px(42.))
                    .justify_center(),
                );
            }
            groups = groups.child(group);
        }
        panel = panel.child(groups);
        div().w_full().h_full().child(panel)
    }
}

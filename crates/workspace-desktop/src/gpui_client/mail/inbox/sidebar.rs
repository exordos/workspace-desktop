//! Рисует почтовую область и связывает её действия с локальным состоянием.

use super::*;
use crate::gpui_client::ui::sidebar_item;

/// Держит значок папки в постоянном слоте, а счётчик у правого края.
fn folder_content(
    palette: Palette,
    icon: Icon,
    icon_color: gpui::Hsla,
    title: gpui::SharedString,
    count: usize,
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

#[cfg(all(test, feature = "gpui-test"))]
mod tests {
    use super::*;
    use crate::gpui_client::ui::ThemeMode;
    use gpui::{Render, TestAppContext, size};

    /// Показывает настоящую строку папки с заданным счётчиком и шириной.
    struct FolderRow {
        count: usize, // Число непрочитанных писем.
        width: f32,   // Ширина строки в пикселях.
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
        let mut panel = div()
            .id("mail-sidebar")
            .debug_selector(|| "mail-sidebar".into())
            .on_key_down(move |event: &gpui::KeyDownEvent, _, app| {
                if event.keystroke.key == "escape" {
                    escape_view.update(app, |this, cx| {
                        this.creating_for = None;
                        this.folder_input.update(cx, |input, cx| input.clear(cx));
                        cx.notify();
                    });
                }
            })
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
            .child(
                compose
                    .render(palette, Some(&state.compose_focus), move |_, app| {
                        view.update(app, |_, cx| cx.emit(MailInboxEvent::Compose));
                    })
                    .debug_selector(|| "mail-compose".into())
                    .h(px(40.))
                    .w_full(),
            );
        let mut groups = div()
            .id("mail-folders-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(16.));
        for mailbox in 0..4 {
            let view = entity.clone();
            let mut group = div().w_full().flex().flex_col().gap(px(8.));
            let mut heading = Button::new(("mail-box", mailbox), "");
            heading.appearance = ButtonAppearance::Ghost;
            let count = state
                .samples
                .iter()
                .filter(|sample| sample.mailbox == mailbox && sample.unread)
                .count();
            let mut avatar = Avatar::from_initials(["E", "W", "P", "P"][mailbox]);
            avatar.size = AvatarSize::Small;
            group = group.child(
                heading
                    .render(
                        palette,
                        Some(&state.mailbox_focus[mailbox]),
                        move |_, app| {
                            view.update(app, |this, cx| {
                                this.expanded[mailbox] = !this.expanded[mailbox];
                                cx.notify();
                            });
                        },
                    )
                    .debug_selector(|| "mail-mailbox-toggle".into())
                    .w_full()
                    .h(px(28.))
                    .px(px(12.))
                    .justify_start()
                    .gap(px(8.))
                    .child(
                        if state.expanded[mailbox] {
                            Icon::ChevronDown
                        } else {
                            Icon::ChevronRight
                        }
                        .element(px(20.), palette.icon),
                    )
                    .child(div().flex_none().child(avatar.render_at(
                        palette,
                        px(28.),
                        gpui::rgb([0x8d6dff, 0xff8438, 0x23a6d5, 0x26c038][mailbox]).into(),
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_size(px(14.))
                            .child(
                                [
                                    "exordos.general@gmail.com",
                                    "workspace@example.com",
                                    "projects@example.com",
                                    "personal@example.com",
                                ][mailbox],
                            ),
                    )
                    .when(count > 0, |row| {
                        row.child(
                            div()
                                .flex_none()
                                .px(px(4.))
                                .rounded_full()
                                .bg(palette.unread)
                                .text_color(gpui::rgb(0xffffff))
                                .h(px(17.))
                                .line_height(px(17.))
                                .text_size(px(14.))
                                .child(count.to_string()),
                        )
                    }),
            );
            if state.expanded[mailbox] {
                let mut folders = div().flex().flex_col().w_full();
                for (folder, item) in state.folders[mailbox].iter().enumerate() {
                    let view = entity.clone();
                    let mut button = Button::new(
                        gpui::ElementId::Name(format!("mail-folder-{mailbox}-{folder}").into()),
                        "",
                    );
                    button.appearance = ButtonAppearance::Ghost;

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
                    folders = folders.child(
                        button
                            .render(palette, Some(&item.focus), move |_, app| {
                                view.update(app, |this, cx| {
                                    this.select_folder(mailbox, folder, cx)
                                });
                            })
                            .debug_selector(move || {
                                format!("mail-folder-{mailbox}-{folder}").into()
                            })
                            .w_full()
                            .h(px(42.))
                            .justify_start()
                            .px(px(12.))
                            .child(folder_content(
                                palette,
                                item.icon,
                                if folder == 6 {
                                    palette.unread
                                } else {
                                    palette.icon
                                },
                                item.title.clone().into(),
                                count,
                            ))
                            .when(selected, |b| b.bg(palette.card_selected))
                            .relative()
                            .child(
                                div()
                                    .absolute()
                                    .bottom_0()
                                    .left_0()
                                    .right_0()
                                    .h(px(1.))
                                    .bg(gpui::white().opacity(0.1)),
                            ),
                    );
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
                    group = group.child(
                        div()
                            .debug_selector(|| "mail-folder-create-form".into())
                            .flex()
                            .gap(px(4.))
                            .child(div().flex_1().min_w_0().child(state.folder_input.clone()))
                            .child(
                                save.render(palette, Some(&state.save_focus), move |_, app| {
                                    view.update(app, |this, cx| this.create_folder(cx));
                                }),
                            ),
                    );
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

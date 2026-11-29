//! Рисует почтовую область и связывает её действия с локальным состоянием.

use super::*;

/// Рисует общий переключатель между всеми и непрочитанными письмами.
pub(in crate::gpui_client::mail) fn render_filters(
    palette: Palette,
    language: Language,
    unread_only: bool,
    focus: &[FocusHandle],
    select: impl Fn(bool, &mut App) + Clone + 'static,
) -> Div {
    let mut filters = div()
        .debug_selector(|| "mail-filters-group".into())
        .flex()
        .w(px(364.))
        .h(px(40.))
        .rounded(px(8.))
        .overflow_hidden()
        .py(px(1.))
        .bg(palette.background)
        .gap(px(1.));
    for (index, key) in ["mail.inbox.all", "mail.inbox.unread"].iter().enumerate() {
        let select = select.clone();
        let mut button = Button::new(("mail-filter", index), "");
        button.appearance = ButtonAppearance::Ghost;
        filters = filters.child(
            button
                .render(palette, Some(&focus[index]), move |_, app| {
                    select(index == 1, app)
                })
                .debug_selector(move || format!("mail-filter-{index}").into())
                .flex_1()
                .min_w_0()
                .h_full()
                .rounded_none()
                .when(index == 0, |button| button.rounded_l(px(8.)))
                .when(index == 1, |button| button.rounded_r(px(8.)))
                .bg(if unread_only == (index == 1) {
                    palette.card_selected
                } else {
                    palette.card
                })
                .child(
                    div()
                        .text_size(px(14.))
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(if unread_only == (index == 1) {
                            palette.text
                        } else {
                            palette.icon
                        })
                        .child(language.tr(key)),
                ),
        );
    }
    filters
}

impl MailInbox {
    /// Строит панель поиска, выбор и прокручиваемый список писем.
    pub(in crate::gpui_client::mail) fn render_list(
        entity: &Entity<Self>,
        palette: Palette,
        _window: &mut Window,
        app: &mut App,
    ) -> Div {
        let state = entity.read(app);
        let language = state.language;
        let visible = state.visible(app);
        let view = entity.clone();
        let filters = render_filters(
            palette,
            language,
            state.unread_only,
            &state.filter_focus,
            move |unread, app| {
                view.update(app, |this, cx| {
                    this.unread_only = unread;
                    this.selected.clear();
                    cx.notify();
                });
            },
        );
        let mut header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .child(filters);
        let view = entity.clone();
        let mode_label = language.tr(if state.selecting {
            "mail.inbox.cancel"
        } else {
            "mail.inbox.select"
        });
        let mut mode = Button::new("mail-select-mode", "");
        mode.appearance = ButtonAppearance::Ghost;
        header = header.child(
            mode.render(palette, Some(&state.mode_focus), move |_, app| {
                view.update(app, |this, cx| {
                    this.selecting = !this.selecting;
                    this.selected.clear();
                    cx.notify();
                });
            })
            .debug_selector(|| "mail-select-mode".into())
            .w(px(129.))
            .h(px(40.))
            .border_1()
            .border_color(gpui::white().opacity(0.1))
            .gap(px(8.))
            .child(Icon::MailListChecks.element(px(28.), gpui::rgb(0x999999).into()))
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(gpui::rgb(0x999999))
                    .child(mode_label),
            ),
        );
        let view = entity.clone();
        let clear = Button::new("mail-clear-search", "×");
        let search = div()
            .debug_selector(|| "mail-search-box".into())
            .flex_1()
            .w(px(364.))
            .max_w(px(364.))
            .min_w(px(180.))
            .h(px(40.))
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(10.))
            .rounded(px(8.))
            .bg(gpui::white().opacity(0.05))
            .child(div().flex_1().min_w_0().child(state.search.clone()))
            .child(Icon::MailSearch.element(px(28.), palette.icon))
            .when(!state.search.read(app).text().is_empty(), |row| {
                row.child(
                    clear.render(palette, Some(&state.clear_focus), move |window, app| {
                        view.update(app, |this, cx| {
                            this.search.update(cx, |input, cx| {
                                input.clear(cx);
                                input.focus(window);
                            });
                        });
                    }),
                )
            });
        header = header.child(div().flex_1()).child(search);
        let view = entity.clone();
        let mut filter = Button::new("mail-advanced", "");

        filter.appearance = ButtonAppearance::Ghost;

        header = header.child(
            filter
                .render(palette, Some(&state.advanced_focus), move |_, app| {
                    view.update(app, |this, cx| {
                        this.advanced = !this.advanced;
                        cx.notify();
                    });
                })
                .size(px(32.))
                .p_0()
                .child(Icon::MailTune.element(px(32.), palette.icon)),
        );
        let folder_title = state.folders[state.mailbox]
            .get(state.folder)
            .map(|folder| folder.title.clone())
            .unwrap_or_default();
        let mut title = div()
            .pt(px(12.))
            .flex()
            .items_center()
            .gap(px(8.))
            .text_color(palette.text)
            .child(folder_title);
        if state.selecting {
            let all = !visible.is_empty()
                && visible
                    .iter()
                    .all(|sample| state.selected.contains(sample.request.id));
            let partial = !state.selected.is_empty() && !all;
            let ids: Vec<_> = visible.iter().map(|sample| sample.request.id).collect();
            let view = entity.clone();
            let mut select_all = Button::new("mail-select-all", if partial { "−" } else { "" });
            select_all.appearance = ButtonAppearance::Ghost;
            select_all.disabled = visible.is_empty();
            title = title
                .child(div().text_color(palette.accent).child(format!(
                    "{}: {}",
                    language.tr("mail.inbox.selected"),
                    state.selected.len()
                )))
                .child(
                    select_all
                        .render(palette, Some(&state.select_all_focus), move |_, app| {
                            view.update(app, |this, cx| {
                                if all {
                                    this.selected.clear();
                                } else {
                                    this.selected.extend(ids.iter().copied());
                                }
                                cx.notify();
                            });
                        })
                        .when(!partial, |button| {
                            button.child(Checkbox::square(
                                "mail-check-all",
                                all,
                                palette,
                                Motion::from_preference(false),
                            ))
                        }),
                );
        }
        let escape_view = entity.clone();
        let mut root = div()
            .id("mail-list")
            .on_key_down(move |event: &gpui::KeyDownEvent, _, app| {
                if event.keystroke.key == "escape" {
                    escape_view.update(app, |this, cx| {
                        this.selecting = false;
                        this.selected.clear();
                        this.advanced = false;
                        cx.notify();
                    });
                }
            })
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .rounded(px(9.))
            .bg(palette.background)
            .child(title)
            .child(header);
        if state.advanced {
            let view = entity.clone();
            let mut starred =
                Button::new("mail-starred-filter", language.tr("mail.inbox.starredOnly"));
            starred.appearance = ButtonAppearance::Ghost;
            root = root.child(
                starred
                    .render(palette, Some(&state.starred_focus), move |_, app| {
                        view.update(app, |this, cx| {
                            this.starred_only = !this.starred_only;
                            this.selected.clear();
                            cx.notify();
                        });
                    })
                    .when(state.starred_only, |b| b.bg(palette.card_selected)),
            );
        }
        if state.selecting {
            let mut bar = div().flex().items_center().gap(px(8.)).pt(px(12.));
            // Одно действие письма переключает отметку в зависимости от выбранных строк.
            let mark_read = state
                .samples
                .iter()
                .any(|sample| state.selected.contains(sample.request.id) && sample.unread);
            let actions = [
                (Icon::MailInventory, "mail.inbox.archive", 4),
                (
                    Icon::Envelope,
                    if mark_read {
                        "mail.inbox.markRead"
                    } else {
                        "mail.inbox.markUnread"
                    },
                    if mark_read { 0 } else { 1 },
                ),
                (Icon::MailReport, "mail.inbox.spam", 5),
                (Icon::MailDelete, "mail.inbox.delete", 2),
                (Icon::MailStar, "mail.inbox.starred", 3),
                (Icon::Reply, "mail.reader.reply", 6),
                (Icon::MailSmile, "mail.reader.reactions", 7),
                (Icon::Forward, "mail.reader.forward", 8),
            ];
            let mut left = div().flex().gap(px(8.));
            let mut right = div().flex().gap(px(8.));
            for (position, (icon, key, index)) in actions.into_iter().enumerate() {
                let view = entity.clone();
                let mut action = Button::new(("mail-bulk", position), "");
                action.appearance = ButtonAppearance::Neutral;
                action.icon = (index != 2).then_some(icon);
                action.disabled = state.selected.is_empty() || index >= 6;
                let focus = if index < 6 {
                    Some(&state.bulk_focus[index])
                } else {
                    None
                };
                let button = action
                    .render_with_icon_size(palette, focus, px(28.), move |_, app| {
                        view.update(app, |this, cx| {
                            for sample in &mut this.samples {
                                if this.selected.contains(sample.request.id) {
                                    match index {
                                        0 => sample.unread = false,
                                        1 => sample.unread = true,
                                        2 => sample.folder = MailDestination::Trash.folder(),
                                        3 => sample.starred = !sample.starred,
                                        4 => sample.folder = MailDestination::Archive.folder(),
                                        5 => sample.folder = MailDestination::Spam.folder(),
                                        _ => {}
                                    }
                                }
                            }
                            this.selected.clear();
                            this.selecting = false;
                            cx.notify();
                        });
                    })
                    .size(px(40.))
                    .p_0()
                    .when(index == 2, |button| {
                        button.child(Icon::MailDelete.element(
                            px(28.),
                            if state.selected.is_empty() {
                                palette.disabled
                            } else {
                                palette.unread
                            },
                        ))
                    })
                    .tooltip(move |_, app| {
                        crate::gpui_client::ui::popup::tooltip(
                            palette,
                            language.tr(key).into(),
                            app,
                        )
                    });
                if position < 4 {
                    left = left.child(button);
                } else {
                    right = right.child(button);
                }
            }
            bar = bar.child(left).child(div().flex_1()).child(right);
            root = root.child(bar);
        }
        let mut list = div()
            .id("mail-message-scroll")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col();
        if visible.is_empty() {
            list = list.child(
                div()
                    .py(px(32.))
                    .text_color(palette.text_secondary)
                    .child(language.tr("mail.inbox.empty")),
            );
        }
        for group in 0..3 {
            let rows: Vec<_> = visible
                .iter()
                .filter(|sample| day_group(sample.date, state.today) == group)
                .collect();
            if rows.is_empty() {
                continue;
            }
            list = list.child(
                div()
                    .flex_none()
                    .pt(px(12.))
                    .pb(px(4.))
                    .text_size(px(16.))
                    .line_height(px(20.))
                    .text_color(palette.text_secondary)
                    .child(language.tr([
                        "mail.inbox.today",
                        "mail.inbox.yesterday",
                        "mail.inbox.week",
                    ][group])),
            );
            for sample in rows {
                list = list.child(super::message_row::render_message_row(
                    entity, state, sample, palette,
                ));
            }
        }
        div().flex_1().min_w_0().h_full().child(root.child(list))
    }
}

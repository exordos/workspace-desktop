//! Рисует общую шапку, фильтры и разделители списка, а также список писем в галерее.

use gpui::{Pixels, SharedString, Stateful};

use crate::gpui_client::{
    mail::toolbar::{action_bar, action_button, action_group, with_unread_dot},
    ui::{FieldAppearance, field, filter_button, popup},
};

use super::*;

const FILTER_WIDTH: Pixels = px(364.);
const SELECT_WIDTH: Pixels = px(129.);
const CONTROL_HEIGHT: Pixels = px(40.);
const CONTROL_GAP: Pixels = px(8.);
const SEARCH_WIDTH: Pixels = px(364.);
const TUNE_SIZE: Pixels = px(32.);

/// Размещает название папки и счётчик выбора с общими отступами списка.
pub(in crate::gpui_client::mail) fn render_list_header(
    palette: Palette,
    language: Language,
    title: impl Into<SharedString>,
    selected_count: Option<usize>,
) -> Div {
    div()
        .debug_selector(|| "mail-list-heading".into())
        .relative()
        .flex_none()
        .min_w_0()
        .h(px(40.))
        .flex()
        .items_center()
        .gap(px(10.))
        .text_size(px(16.))
        .line_height(px(16.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .child(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .h(px(1.))
                .bg(palette.text.opacity(0.1)),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(palette.text)
                .child(title.into()),
        )
        .when_some(selected_count, |header, count| {
            header.child(
                div()
                    .flex_none()
                    .text_color(palette.accent)
                    .child(format!("{}: {count}", language.tr("mail.inbox.selected"))),
            )
        })
}

/// Показывает общий чекбокс выбора загруженных писем. None означает частичный выбор.
pub(in crate::gpui_client::mail) fn render_select_all(
    id: &'static str,
    palette: Palette,
    title: &str,
    focus: &FocusHandle,
    checked: Option<bool>,
    enabled: bool,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut button = Button::new(id, if checked.is_some() { "" } else { "−" });
    button.appearance = ButtonAppearance::Ghost;
    button.disabled = !enabled;
    let title = title.to_owned();
    button
        .render(palette, Some(focus), activate)
        .debug_selector(move || id.into())
        .flex_none()
        .size(px(18.))
        .min_w(px(18.))
        .p_0()
        .rounded(px(4.))
        .when_some(checked, |button, checked| {
            button.child(Checkbox::square(
                "mail-check-all",
                checked,
                palette,
                Motion::from_preference(false),
            ))
        })
        .tooltip(move |_, app| popup::tooltip(palette, title.clone().into(), app))
}

/// Держит переключатель рядом с фильтрами, а поиск выравнивает справа и переносит при нехватке места.
pub(in crate::gpui_client::mail) fn render_list_controls(
    filters: Div,
    toggle: Option<Stateful<Div>>,
    search_group: Option<Div>,
) -> Div {
    let left_width = FILTER_WIDTH
        + toggle
            .as_ref()
            .map_or(px(0.), |_| SELECT_WIDTH + CONTROL_GAP);
    div()
        .debug_selector(|| "mail-list-controls".into())
        .flex_none()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(CONTROL_GAP)
        .w_full()
        .child(
            div()
                .flex_none()
                .w(left_width)
                .max_w_full()
                .flex()
                .items_center()
                .gap(CONTROL_GAP)
                .child(filters)
                .children(toggle),
        )
        .children(search_group)
}

/// Рисует переключатель режима выбора, оставляя действие у вызывающего списка.
pub(in crate::gpui_client::mail) fn render_select_mode(
    id: &'static str,
    palette: Palette,
    title: &str,
    focus: &FocusHandle,
    enabled: bool,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let mut button = Button::new(id, "");
    button.appearance = ButtonAppearance::Ghost;
    button.disabled = !enabled;
    let foreground = if enabled {
        palette.text_secondary
    } else {
        palette.disabled
    };
    button
        .render(palette, Some(focus), activate)
        .debug_selector(move || id.into())
        .flex_none()
        .w(SELECT_WIDTH)
        .h(CONTROL_HEIGHT)
        .px(px(16.))
        .border_color(palette.text.opacity(0.1))
        .gap(CONTROL_GAP)
        .child(
            div()
                .flex_none()
                .child(Icon::MailListChecks.element(px(28.), foreground)),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_size(px(14.))
                .line_height(px(16.))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(foreground)
                .child(title.to_owned()),
        )
}

/// Отделяет группу писем по дню от предыдущих строк или панели действий.
pub(in crate::gpui_client::mail) fn render_day_heading(
    palette: Palette,
    title: impl Into<SharedString>,
) -> Div {
    div()
        .flex_none()
        .pt(px(12.))
        .pb(px(4.))
        .text_size(px(16.))
        .line_height(px(20.))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(palette.text_muted)
        .child(title.into())
}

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
        .w(FILTER_WIDTH)
        .min_w_0()
        .h(CONTROL_HEIGHT)
        .rounded(px(8.))
        .overflow_hidden()
        .py(px(1.))
        .bg(palette.background)
        .gap(px(1.));
    for (index, key) in ["mail.inbox.all", "mail.inbox.unread"].iter().enumerate() {
        let select = select.clone();
        let selected = unread_only == (index == 1);
        filters = filters.child(
            filter_button(
                ("mail-filter", index),
                language.tr(key),
                selected,
                Palette {
                    text: if selected { palette.text } else { palette.icon },
                    ..palette
                },
                Some(&focus[index]),
                move |_, app| select(index == 1, app),
            )
            .debug_selector(move || format!("mail-filter-{index}").into())
            .flex_1()
            .flex_shrink()
            .min_w_0()
            .h_full()
            .when(index == 0, |button| button.rounded_l(px(8.)))
            .when(index == 1, |button| {
                button.min_w(px(120.)).rounded_r(px(8.))
            }),
        );
    }
    filters
}

impl MailInbox {
    /// Показывает поиск по письмам галереи и переключатель дополнительных фильтров.
    fn search_group(
        entity: &Entity<Self>,
        state: &Self,
        palette: Palette,
        window: &Window,
        app: &App,
    ) -> Div {
        let input = state.search.read(app);
        let search_control = div()
            .flex()
            .w_full()
            .min_w_0()
            .items_center()
            .gap(CONTROL_GAP)
            .child(div().flex_1().min_w_0().child(state.search.clone()));
        let search_control = if input.text().is_empty() {
            search_control.child(
                div()
                    .flex_none()
                    .child(Icon::MailSearch.element(px(28.), palette.icon)),
            )
        } else {
            let mut clear = Button::new("mail-clear-search", "");
            clear.appearance = ButtonAppearance::Ghost;
            clear.icon = Some(Icon::Close);
            let search = state.search.downgrade();
            let title = state.language.tr("desktop.sidebar.clearSearch");
            search_control.child(
                clear
                    .render(palette, Some(&state.clear_focus), move |window, app| {
                        let _ = search.update(app, |input, cx| {
                            input.clear(cx);
                            input.focus(window);
                        });
                    })
                    .debug_selector(|| "mail-clear-search".into())
                    .flex_none()
                    .size(px(28.))
                    .min_w(px(28.))
                    .p_0()
                    .tooltip(move |_, app| popup::tooltip(palette, title.into(), app)),
            )
        };
        let mut filter = Button::new("mail-advanced", "");
        filter.appearance = ButtonAppearance::Ghost;
        let view = entity.clone();
        let title = state.language.tr("mail.inbox.filters");
        let search = field(palette, FieldAppearance::Normal, search_control)
            .debug_selector(|| "mail-search-box".into())
            .w(SEARCH_WIDTH)
            .min_w_0()
            .flex_shrink()
            .h(CONTROL_HEIGHT)
            .pl(px(11.))
            .pr(px(7.))
            .bg(palette.text.opacity(0.05))
            .border_color(
                if input.is_focused(window) && palette.keyboard_focus_visible() {
                    palette.focus
                } else {
                    gpui::transparent_black()
                },
            );
        div()
            .flex_grow()
            .w(SEARCH_WIDTH + CONTROL_GAP + TUNE_SIZE)
            .max_w_full()
            .flex()
            .items_center()
            .justify_end()
            .gap(CONTROL_GAP)
            .child(search)
            .child(
                filter
                    .render(palette, Some(&state.advanced_focus), move |_, app| {
                        view.update(app, |this, cx| {
                            this.advanced = !this.advanced;
                            cx.notify();
                        });
                    })
                    .debug_selector(|| "mail-search-filters".into())
                    .flex_none()
                    .size(TUNE_SIZE)
                    .p_0()
                    .child(Icon::MailTune.element(TUNE_SIZE, palette.icon))
                    .tooltip(move |_, app| popup::tooltip(palette, title.into(), app)),
            )
    }

    /// Строит панель поиска, выбор и прокручиваемый список писем.
    pub(in crate::gpui_client::mail) fn render_list(
        entity: &Entity<Self>,
        palette: Palette,
        window: &mut Window,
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
        let view = entity.clone();
        let mode_label = language.tr(if state.selecting {
            "mail.inbox.cancel"
        } else {
            "mail.inbox.select"
        });
        let mode = render_select_mode(
            "mail-select-mode",
            palette,
            mode_label,
            &state.mode_focus,
            true,
            move |_, app| {
                view.update(app, |this, cx| {
                    this.selecting = !this.selecting;
                    this.selected.clear();
                    cx.notify();
                });
            },
        );
        let search = Self::search_group(entity, state, palette, window, app);
        let controls = render_list_controls(filters, Some(mode), Some(search));
        let folder_title = state.folders[state.mailbox]
            .get(state.folder)
            .map(|folder| folder.title.clone())
            .unwrap_or_default();
        let mut title = render_list_header(
            palette,
            language,
            folder_title,
            state.selecting.then_some(state.selected.len()),
        );
        if state.selecting {
            let all = !visible.is_empty()
                && visible
                    .iter()
                    .all(|sample| state.selected.contains(sample.request.id));
            let partial = !state.selected.is_empty() && !all;
            let ids: Vec<_> = visible.iter().map(|sample| sample.request.id).collect();
            let view = entity.clone();
            let select_title = language.tr(if all {
                "mail.page.clearSelection"
            } else {
                "mail.page.selectLoaded"
            });
            title = title.child(render_select_all(
                "mail-select-all",
                palette,
                select_title,
                &state.select_all_focus,
                (!partial).then_some(all),
                !visible.is_empty(),
                move |_, app| {
                    view.update(app, |this, cx| {
                        if all {
                            this.selected.clear();
                        } else {
                            this.selected.extend(ids.iter().copied());
                        }
                        cx.notify();
                    });
                },
            ));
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
            .child(controls);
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
            let mut left = action_group();
            let mut right = action_group();
            for (position, (icon, key, index)) in actions.into_iter().enumerate() {
                let view = entity.clone();
                let button = action_button(
                    ("mail-bulk", position),
                    palette,
                    icon,
                    language.tr(key),
                    state.bulk_focus.get(index),
                    (!state.selected.is_empty() && index < 6).then_some(
                        move |_: &mut Window, app: &mut App| {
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
                        },
                    ),
                )
                .debug_selector(move || format!("mail-preview-bulk-{position}").into());
                let button = if index == 1 {
                    with_unread_dot(button, palette, !state.selected.is_empty())
                } else {
                    button
                };
                if position < 4 {
                    left = left.child(button);
                } else {
                    right = right.child(button);
                }
            }
            root = root.child(action_bar(left, right).mt(px(12.)));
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
            list = list.child(render_day_heading(
                palette,
                language.tr([
                    "mail.inbox.today",
                    "mail.inbox.yesterday",
                    "mail.inbox.week",
                ][group]),
            ));
            for sample in rows {
                list = list.child(super::message_row::render_message_row(
                    entity, state, sample, palette,
                ));
            }
        }
        div().flex_1().min_w_0().h_full().child(root.child(list))
    }
}

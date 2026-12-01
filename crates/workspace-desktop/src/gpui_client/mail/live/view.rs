//! Рисует рабочую почту общими компонентами и подготавливает подписи из данных Core.
//! Здесь перечислены состояния каталога, списка и читателя.

use chrono::NaiveDate;
use gpui::{App, Context, Div, IntoElement, Render, Window, div, prelude::*, px};
use workspace_core::{mail::MessageDetails, storage::HistoryTime};

use crate::{
    gpui_client::ui::{Button, ButtonAppearance, Icon, Palette, TextRole, label},
    platform::message_time::{LocalTime, current_local_datetime, format_local_time},
};

use super::super::{
    inbox::{
        message_list::{
            render_day_heading, render_filters, render_list_controls, render_list_header,
        },
        message_row::{RowView, render_row},
        sidebar::{
            FolderView, MailboxView, folder_form, mailbox_groups, render_folder, render_mailbox,
            sidebar_panel,
        },
    },
    mail_layout, mail_main,
    reader::ReaderMessage,
    toolbar,
};
use super::write::FolderForm;
use super::*;

impl Render for LiveMail {
    /// Показывает папки и список или письмо без второй верхней панели.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        if std::mem::take(&mut self.focus_reader) {
            window.focus(&self.back_focus);
        }
        if let Some(id) = self.restore_focus.take() {
            let focus = self
                .rows
                .iter()
                .find(|row| row.data.id == id)
                .or_else(|| self.rows.first())
                .map(|row| &row.focus)
                .unwrap_or(&self.filter_focus[usize::from(self.unread_only)]);
            window.focus(focus);
        }
        self.sync_connection_focus(window, cx);
        self.sync_editor_focus(window, cx);
        self.sync_delete_focus(window, cx);
        let sidebar = self.directory_panel(palette, cx);
        let main = if let Some(reading) = &self.reading {
            self.reading_panel(reading, palette, cx)
        } else if let Some(drafts) = self.drafts_panel(palette, cx) {
            drafts
        } else {
            self.list_panel(palette, cx)
        };
        div()
            .id("workspace-section-mail")
            .debug_selector(|| "workspace-section-mail".into())
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .font_family("Inter")
            .relative()
            .child(mail_layout(sidebar, mail_main(main)))
            .children(self.editor_overlay(palette, cx))
            .children(self.delete_confirmation(palette, cx))
            .children(self.mailbox_form_overlay())
    }
}

impl LiveMail {
    /// Собирает боковую панель с доступными группами и серверными счётчиками.
    fn directory_panel(&self, palette: Palette, cx: &mut Context<Self>) -> Div {
        let panel = sidebar_panel(palette);
        let status = match self.directory {
            Load::Loading => Some(self.notice(
                "mail-directory-loading",
                "mail.page.loadingFolders",
                palette,
            )),
            Load::Failed(problem) => {
                let view = cx.weak_entity();
                Some(self.failure(
                    "mail-directory-failed",
                    "mail-directory-retry",
                    problem,
                    &self.directory_focus,
                    palette,
                    move |_, app| {
                        let _ = view.update(app, |page, cx| page.load_directory(cx));
                    },
                ))
            }
            Load::Ready => None,
        };
        if let Some(status) = status {
            return div().size_full().child(panel.child(status));
        }
        let mut groups = mailbox_groups();
        for (index, group) in self.groups.iter().enumerate() {
            let title = match &group.source {
                GroupSource::External(mailbox) => {
                    mailbox.address.as_deref().unwrap_or(&mailbox.provider)
                }
                GroupSource::Workspace => self.language.tr("mail.page.workspaceFolders"),
                GroupSource::Other => self.language.tr("mail.page.otherFolders"),
            };
            let view = cx.weak_entity();
            let group_focus = group.focus.clone();
            let header = render_mailbox(
                palette,
                MailboxView {
                    id: ("mail-live-group", index).into(),
                    title,
                    initial: title.chars().next().unwrap_or('?').to_string(),
                    unread: group.folders.iter().fold(0_u64, |count, folder| {
                        count.saturating_add(folder.data.unread_count)
                    }),
                    expanded: group.expanded,
                    focus: &group.focus,
                    color_index: index,
                },
                move |_, app| {
                    let _ = view.update(app, |page, cx| {
                        if let Some(group) = page
                            .groups
                            .iter_mut()
                            .find(|group| group.focus == group_focus)
                        {
                            group.expanded = !group.expanded;
                            cx.notify();
                        }
                    });
                },
            );
            let mut block = div().w_full().flex().flex_col().gap(px(8.)).child(header);
            if let GroupSource::External(mailbox) = &group.source {
                block = block.child(self.mailbox_controls(mailbox, group, palette, cx));
            }
            if group.expanded {
                let mut folders = div().flex().flex_col().w_full();
                for folder in &group.folders {
                    let id = folder.data.id;
                    let view = cx.weak_entity();
                    folders = folders.child(render_folder(
                        palette,
                        FolderView {
                            id: format!("mail-folder-{id}"),
                            title: self.folder_label(&folder.data),
                            icon: folder_icon(folder.data.kind),
                            unread: folder.data.unread_count,
                            selected: self.starred_scope.is_none() && self.folder == Some(id),
                            trash: folder.data.kind == FolderKind::Trash,
                            focus: &folder.focus,
                        },
                        move |_, app| {
                            let _ = view.update(app, |page, cx| {
                                page.cancel_mailbox_navigation();
                                page.select_folder(id, cx);
                            });
                        },
                    ));
                }
                if let Some(scope) = group.starred_scope() {
                    let view = cx.weak_entity();
                    let suffix = match scope {
                        MessageScope::Mailbox(id) => id.to_string(),
                        _ => "workspace".to_owned(),
                    };
                    folders = folders.child(render_folder(
                        palette,
                        FolderView {
                            id: format!("mail-starred-{suffix}"),
                            title: self.language.tr("mail.inbox.starred"),
                            icon: Icon::MailStar,
                            unread: 0,
                            selected: self.starred_scope == Some(scope),
                            trash: false,
                            focus: &group.starred_focus,
                        },
                        move |_, app| {
                            let _ = view.update(app, |page, cx| page.select_starred(scope, cx));
                        },
                    ));
                }
                block = block.child(folders);
                if let Some(mailbox) = group.creation_scope() {
                    if let Some(form) = self
                        .changes
                        .form
                        .as_ref()
                        .filter(|form| form.mailbox == mailbox)
                    {
                        block = block.child(self.create_folder_form(form, palette, cx));
                    }
                    let view = cx.weak_entity();
                    let selector = format!(
                        "mail-add-folder-{}",
                        mailbox.map_or_else(|| "workspace".to_owned(), |id| id.to_string())
                    );
                    let mut button = Button::new(
                        gpui::SharedString::from(selector.clone()),
                        self.language.tr("mail.inbox.addFolder"),
                    );
                    button.appearance = ButtonAppearance::Ghost;
                    button.icon = Some(Icon::Add);
                    button.disabled =
                        self.changes.form.as_ref().is_some_and(|form| {
                            form.pending || form.problem == Some(Problem::Unknown)
                        });
                    block = block.child(
                        button
                            .render(palette, Some(&group.add_focus), move |window, app| {
                                let _ = view.update(app, |page, cx| {
                                    page.open_folder_form(mailbox, window, cx)
                                });
                            })
                            .w_full()
                            .h(px(42.))
                            .debug_selector(move || selector.clone().into()),
                    );
                }
            }
            groups = groups.child(block);
        }
        let another = self.connected_mailboxes().next().is_some();
        if another
            || self.folder.is_some()
            || self.starred_scope.is_some()
            || self.shows_server_drafts()
        {
            groups = groups.child(self.connect_mailbox_button(false, another, palette, cx));
        }
        let panel = panel
            .child(self.draft_commands(palette, cx))
            .child(groups)
            .when_some(self.changes.folder_problem, |panel, problem| {
                let view = cx.weak_entity();
                panel.child(self.failure(
                    "mail-folder-refresh-failed",
                    "mail-folder-refresh-retry",
                    problem,
                    &self.changes.refresh_focus,
                    palette,
                    move |_, app| {
                        let _ = view.update(app, |page, cx| page.refresh_folders(cx));
                    },
                ))
            });
        div().size_full().child(panel)
    }

    /// Рисует форму рядом с выбранным ящиком и сохраняет её при отказе.
    fn create_folder_form(
        &self,
        form: &FolderForm,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Div {
        let view = cx.weak_entity();
        let field = if let Some(name) = form.frozen_name() {
            label(palette, TextRole::Body, name.to_owned())
                .truncate()
                .into_any_element()
        } else {
            form.input.clone().into_any_element()
        };
        let mut save = Button::new(
            "mail-save-folder",
            self.language.tr(if form.problem == Some(Problem::Unknown) {
                "mail.reader.retry"
            } else {
                "mail.inbox.create"
            }),
        );
        save.appearance = ButtonAppearance::Primary;
        save.disabled = form.pending;
        let save = save
            .render(palette, Some(&self.changes.save_focus), move |_, app| {
                let _ = view.update(app, |page, cx| page.submit_folder(cx));
            })
            .debug_selector(|| "mail-save-folder".into());
        let view = cx.weak_entity();
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .on_key_down(move |event: &gpui::KeyDownEvent, _, app| {
                if event.keystroke.key == "escape" {
                    let _ = view.update(app, |page, cx| page.close_folder_form(cx));
                }
            })
            .child(folder_form(field, save))
            .when_some(form.problem, |form, problem| {
                form.child(self.notice("mail-folder-write-failed", problem.key(), palette))
            })
            .when(form.pending, |form| {
                form.child(self.notice("mail-folder-saving", "mail.page.saving", palette))
            })
            .when(!form.pending, |form| {
                let view = cx.weak_entity();
                form.child(command(
                    "mail-cancel-folder",
                    self.language.tr("mail.inbox.cancel"),
                    &self.changes.cancel_focus,
                    palette,
                    move |_, app| {
                        let _ = view.update(app, |page, cx| page.close_folder_form(cx));
                    },
                ))
            })
    }

    /// Показывает текущую выдачу. При ошибке догрузки успешные строки остаются на месте.
    fn list_panel(&self, palette: Palette, cx: &mut Context<Self>) -> Div {
        let root = div()
            .id("mail-list")
            .debug_selector(|| "mail-list".into())
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .rounded(px(9.))
            .bg(palette.background);
        if !matches!(self.directory, Load::Ready) {
            return div().size_full().child(root);
        }
        let selected = self
            .groups
            .iter()
            .flat_map(|group| &group.folders)
            .find(|folder| Some(folder.data.id) == self.folder);
        let title = if self.starred_scope.is_some() {
            self.language.tr("mail.inbox.starred")
        } else if let Some(folder) = selected {
            self.folder_label(&folder.data)
        } else {
            let has_mailbox = self.connected_mailboxes().next().is_some();
            let key = if has_mailbox {
                "mail.page.noFolders"
            } else {
                "mail.page.noMailboxes"
            };
            let mut empty = div()
                .flex_1()
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(self.notice("mail-directory-empty", key, palette));
            if !has_mailbox {
                empty = empty.child(self.connect_mailbox_button(true, false, palette, cx));
            }
            return div().size_full().child(root.child(empty));
        };
        let view = cx.weak_entity();
        let filters = render_filters(
            palette,
            self.language,
            self.unread_only,
            &self.filter_focus,
            move |unread, app| {
                let _ = view.update(app, |page, cx| page.filter(unread, cx));
            },
        );
        let mut list = div()
            .id("mail-message-scroll")
            .debug_selector(|| "mail-message-scroll".into())
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.list_scroll)
            .flex()
            .flex_col();
        let local_time = LocalTime::system();
        let today = current_local_datetime().date();
        let mut last_day = None;
        for row in &self.rows {
            let (day, time) = row_date(&row.data, &local_time);
            if let Some(day) = day
                && last_day != Some(day)
            {
                list = list.child(self.day_heading(day, today, palette));
            }
            last_day = day;
            let id = row.data.id;
            let view = cx.weak_entity();
            list = list.child(render_row(
                palette,
                RowView {
                    id: id.to_string(),
                    sender: self.sender(&row.data),
                    subject: self.subject(&row.data),
                    preview: &row.data.preview,
                    time: &time,
                    unread: !row.data.read,
                    starred: row.data.starred,
                    check: self.bulk.check(id),
                    thread_count: None,
                    focus: &row.focus,
                },
                move |app| {
                    let _ = view.update(app, |page, cx| page.activate_list_row(id, cx));
                },
            ));
        }
        let footer = match self.list {
            Load::Loading => self.notice("mail-list-loading", "mail.page.loadingMessages", palette),
            Load::Failed(problem) => {
                let request = self.list_retry;
                let view = cx.weak_entity();
                self.failure(
                    "mail-list-failed",
                    if problem == Problem::Refresh {
                        "mail-list-refresh"
                    } else {
                        "mail-list-retry"
                    },
                    problem,
                    &self.list_focus,
                    palette,
                    move |_, app| {
                        let _ = view.update(app, |page, cx| page.load_list(request, cx));
                    },
                )
            }
            Load::Ready if self.rows.is_empty() => self.notice(
                "mail-list-empty",
                if self.unread_only {
                    "mail.page.noUnread"
                } else {
                    "mail.inbox.empty"
                },
                palette,
            ),
            Load::Ready if self.next.is_some() => {
                let view = cx.weak_entity();
                div().py(px(12.)).child(command(
                    "mail-load-more",
                    self.language.tr("mail.page.more"),
                    &self.list_focus,
                    palette,
                    move |_, app| {
                        let _ = view.update(app, |page, cx| page.load_list(ListRequest::More, cx));
                    },
                ))
            }
            Load::Ready => div(),
        };
        div().size_full().child(
            root.child(
                render_list_header(
                    palette,
                    self.language,
                    title.to_owned(),
                    self.bulk_selected_count(),
                )
                .children(self.bulk_select_all(palette, cx)),
            )
            .child(render_list_controls(
                filters,
                self.bulk_toggle(palette, cx),
                None,
            ))
            .when_some(self.bulk_toolbar(palette, cx), |root, bar| {
                root.child(div().flex_none().pt(px(12.)).child(bar))
            })
            .child(list.child(footer)),
        )
    }

    /// Держит Back доступным во время чтения и после отказа.
    fn reading_panel(&self, reading: &Reading, palette: Palette, cx: &mut Context<Self>) -> Div {
        if matches!(reading.load, Load::Ready) {
            return div().size_full().child(self.reader.clone());
        }
        let view = cx.weak_entity();
        let back = toolbar::action_button(
            "reader-back",
            palette,
            Icon::ChevronLeft,
            self.language.tr("mail.reader.back"),
            Some(&self.back_focus),
            Some(move |_: &mut Window, app: &mut App| {
                let _ = view.update(app, |page, cx| page.close_reader(true, cx));
            }),
        )
        .debug_selector(|| "reader-back".into());
        let status = match reading.load {
            Load::Loading => self.notice("mail-reader-loading", "mail.reader.loading", palette),
            Load::Failed(problem) => {
                let id = reading.id;
                let view = cx.weak_entity();
                self.failure(
                    "mail-reader-failed",
                    "reader-retry",
                    problem,
                    &self.retry_focus,
                    palette,
                    move |_, app| {
                        let _ = view.update(app, |page, cx| page.open(id, cx));
                    },
                )
            }
            Load::Ready => div(),
        };
        div().size_full().child(
            div()
                .id("mail-reader")
                .debug_selector(|| "mail-reader".into())
                .size_full()
                .flex()
                .flex_col()
                .gap(px(20.))
                .child(toolbar::action_group().child(back))
                .child(status),
        )
    }

    /// Показывает устойчивую подпись загрузки или пустого списка.
    fn notice(&self, id: &'static str, key: &'static str, palette: Palette) -> Div {
        div()
            .flex_none()
            .py(px(12.))
            .text_color(palette.text_secondary)
            .debug_selector(move || id.into())
            .child(self.language.tr(key))
    }

    /// Подписывает служебную папку по назначению, а пользовательскую — её серверным именем.
    fn folder_label<'a>(&self, folder: &'a Folder) -> &'a str {
        match folder.kind {
            FolderKind::Drafts if folder.mailbox_id.is_some() => {
                self.language.tr("mail.inbox.drafts")
            }
            FolderKind::Sent if folder.mailbox_id.is_some() => self.language.tr("mail.inbox.sent"),
            _ => &folder.name,
        }
    }

    /// Различает сетевые отказы и добавляет только уместное следующее действие.
    fn failure(
        &self,
        id: &'static str,
        button: &'static str,
        problem: Problem,
        focus: &FocusHandle,
        palette: Palette,
        retry: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Div {
        div()
            .flex_none()
            .flex()
            .flex_col()
            .items_start()
            .child(self.notice(id, problem.key(), palette))
            .when(problem.retryable(), |state| {
                state.child(command(
                    button,
                    self.language.tr(if problem == Problem::Refresh {
                        "mail.page.refresh"
                    } else {
                        "mail.reader.retry"
                    }),
                    focus,
                    palette,
                    retry,
                ))
            })
    }

    /// Показывает границу местного дня и оставляет строки в серверном порядке.
    fn day_heading(&self, day: NaiveDate, today: NaiveDate, palette: Palette) -> Div {
        let title = if day == today {
            self.language.tr("mail.inbox.today").to_owned()
        } else if Some(day) == today.pred_opt() {
            self.language.tr("mail.inbox.yesterday").to_owned()
        } else {
            day.format(if self.language.code() == "en" {
                "%m/%d/%Y"
            } else {
                "%d.%m.%Y"
            })
            .to_string()
        };
        render_day_heading(palette, title)
    }

    /// Возвращает отправителя, когда сервер знает только его адрес.
    fn sender<'a>(&self, message: &'a MessageSummary) -> &'a str {
        if message.from_address.is_empty() {
            self.language.tr("mail.page.noSender")
        } else {
            &message.from_address
        }
    }

    /// Показывает отсутствие темы письма понятной короткой подписью.
    fn subject<'a>(&self, message: &'a MessageSummary) -> &'a str {
        if message.subject.is_empty() {
            self.language.tr("mail.page.noSubject")
        } else {
            &message.subject
        }
    }
}

/// Готовит тему, отправителя, дату и обычный текст для общего читателя.
pub(super) fn reader_message(message: MessageDetails, time: String) -> ReaderMessage {
    let summary = message.summary;
    ReaderMessage {
        id: summary.id.to_string(),
        author: summary.from_address.clone(),
        address: summary.from_address,
        subject: summary.subject,
        time,
        body: message.body,
        read: summary.read,
        starred: summary.starred,
    }
}

/// Показывает время открытого письма в формате выбранного языка.
pub(super) fn reader_time(time: Option<&HistoryTime>, language: Language) -> String {
    time.map(|stamp| format_local_time(stamp, language.code()))
        .unwrap_or_default()
}

/// Выбирает время отправки или время появления письма в Workspace.
pub(super) fn display_time(message: &MessageSummary) -> Option<HistoryTime> {
    message
        .sent_at
        .as_deref()
        .and_then(HistoryTime::parse)
        .or_else(|| HistoryTime::parse(&message.created_at))
}

/// Возвращает день и время в системном часовом поясе, если сервер прислал дату.
fn row_date(message: &MessageSummary, local: &LocalTime) -> (Option<NaiveDate>, String) {
    let Some(stamp) = display_time(message).and_then(|time| local.history_stamp(&time)) else {
        return (None, String::new());
    };
    let date = NaiveDate::from_ymd_opt(
        stamp.date.year.into(),
        stamp.date.month.into(),
        stamp.date.day.into(),
    );
    (date, stamp.short_time())
}

/// Возвращает значок, соответствующий типу физической папки.
fn folder_icon(kind: FolderKind) -> Icon {
    match kind {
        FolderKind::Inbox => Icon::MailInbox,
        FolderKind::Sent => Icon::MailSend,
        FolderKind::Drafts => Icon::MailDraft,
        FolderKind::Archive => Icon::MailInventory,
        FolderKind::Spam => Icon::MailReport,
        FolderKind::Trash => Icon::MailDelete,
        FolderKind::Custom | FolderKind::Unknown => Icon::Folder,
    }
}

/// Рисует доступное действие с устойчивым фокусом и селектором.
fn command(
    id: &'static str,
    title: &'static str,
    focus: &FocusHandle,
    palette: Palette,
    activate: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    let mut button = Button::new(id, title);
    button.appearance = ButtonAppearance::Ghost;
    button
        .render(palette, Some(focus), activate)
        .debug_selector(move || id.into())
}

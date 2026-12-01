//! Выделяет загруженные письма и проводит одну команду по каждому UUID.
//! Здесь также собраны команды выбора и итог с возможностью проверить незавершённые операции.

use gpui::{App, Div, ElementId, Stateful, Window, div, prelude::*};
use workspace_core::mail::can_move_message;

use crate::gpui_client::ui::{Button, ButtonAppearance, Icon, Palette, TextRole, label};

use super::super::{
    inbox::message_list::{render_select_all, render_select_mode},
    toolbar,
};
use super::write::MessageFailure;
use super::*;

/// Массовый выбор и одна активная очередь текущего входа.
pub(super) struct Bulk {
    selected: Option<HashSet<Uuid>>, // None оставляет строки в обычном режиме открытия.
    choosing_folder: bool,           // Показывает доступные назначения переноса.
    running: bool,                   // Последовательная очередь ещё не завершена.
    result: Option<BatchResult>,     // Итог последней команды, включая её точные исходные UUID.
    toggle_focus: FocusHandle,       // Фокус входа или выхода из выбора.
    all_focus: FocusHandle,          // Фокус выбора загруженных писем.
    action_focus: [FocusHandle; 8],  // Фокус флагов, меню переноса и трёх папок быстрого доступа.
    retry_focus: FocusHandle,        // Фокус повтора только незавершённых операций.
    details_focus: FocusHandle,      // Фокус раскрытия списка итогов.
    showing_results: bool,           // Пользователь раскрыл итог по каждому письму.
}

impl Bulk {
    /// Подготавливает состояния для одной страницы и фокус её команд.
    pub(super) fn new(cx: &mut Context<LiveMail>) -> Self {
        Self {
            selected: None,
            choosing_folder: false,
            running: false,
            result: None,
            toggle_focus: cx.focus_handle().tab_stop(true),
            all_focus: cx.focus_handle().tab_stop(true),
            action_focus: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            retry_focus: cx.focus_handle().tab_stop(true),
            details_focus: cx.focus_handle().tab_stop(true),
            showing_results: false,
        }
    }

    /// Возвращает состояние отметки строки в режиме выбора.
    pub(super) fn check(&self, id: Uuid) -> Option<bool> {
        self.selected
            .as_ref()
            .map(|selected| selected.contains(&id))
    }
}

/// Снимок строки, чтобы результат оставался читаемым после переноса из списка.
struct BatchTarget {
    id: Uuid,        // Точный UUID исходной строки.
    subject: String, // Тема, показанная в момент выбора.
}

/// Хранит итог одной команды, оставляя для повтора только подходящие письма.
struct BatchResult {
    action: MessageAction, // Явная цель операции остаётся прежней при повторе.
    attempt: Uuid,         // Связывает итог с последней попыткой именно этой команды.
    confirmed: Vec<BatchTarget>, // Письма, состояние которых подтвердилось.
    failures: Vec<(BatchTarget, Problem)>, // Отклонённые и неопределённые исходы.
}

impl BatchResult {
    /// Учитывает исход отдельного письма и сохраняет неизвестные исходы отдельно от отказов.
    fn record(&mut self, target: BatchTarget, result: Result<(), Problem>) {
        match result {
            Ok(()) => self.confirmed.push(target),
            Err(problem) => self.failures.push((target, problem)),
        }
    }

    /// Проверяет, что первоначальную ошибку не вытеснила новая команда или сверка.
    fn still_current(&self, problem: Problem, latest: Option<MessageFailure>) -> bool {
        latest
            == Some(MessageFailure {
                attempt: self.attempt,
                action: self.action,
                problem,
            })
    }

    /// Выделяет письма, для которых безопасно продолжить то же намерение.
    fn take_retries(
        &mut self,
        mut latest: impl FnMut(Uuid) -> Option<MessageFailure>,
    ) -> Vec<BatchTarget> {
        let attempt = self.attempt;
        let action = self.action;
        self.failures
            .extract_if(.., |(target, problem)| {
                problem.retryable()
                    && latest(target.id)
                        == Some(MessageFailure {
                            attempt,
                            action,
                            problem: *problem,
                        })
            })
            .map(|(target, _)| target)
            .collect()
    }
}

impl LiveMail {
    /// Выключает выбор при смене области или фильтра и оставляет итог уже начатой записи.
    pub(super) fn clear_bulk_selection(&mut self) {
        self.bulk.selected = None;
        self.bulk.choosing_folder = false;
    }

    /// Убирает из выбора письма, которых больше нет в загруженных страницах.
    pub(super) fn retain_visible_bulk_selection(&mut self) {
        if let Some(selected) = &mut self.bulk.selected {
            selected.retain(|id| self.row_ids.contains(id));
        }
    }

    /// Открывает письмо в обычном режиме или переключает его отметку в массовом выборе.
    pub(super) fn activate_list_row(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let allowed = self.row_ids.contains(&id) && !self.message_write_blocked(id);
        let Some(selected) = &mut self.bulk.selected else {
            self.open(id, cx);
            return;
        };
        if allowed {
            if !selected.remove(&id) {
                selected.insert(id);
            }
            self.bulk.choosing_folder = false;
            cx.notify();
        }
    }

    /// Собирает только доступные для новой команды строки текущего списка.
    fn selectable_ids(&self) -> impl Iterator<Item = Uuid> + '_ {
        self.rows
            .iter()
            .map(|row| row.data.id)
            .filter(|id| !self.message_write_blocked(*id))
    }

    /// Помечает все загруженные подходящие письма, не запрашивая дополнительные страницы.
    fn toggle_all_loaded(&mut self, cx: &mut Context<Self>) {
        let Some(selected) = &self.bulk.selected else {
            return;
        };
        let available: HashSet<_> = self.selectable_ids().collect();
        self.bulk.selected = Some(if *selected == available {
            HashSet::new()
        } else {
            available
        });
        self.bulk.choosing_folder = false;
        cx.notify();
    }

    /// Возвращает назначения, подходящие всем выбранным письмам.
    fn bulk_destinations(&self) -> Vec<&FolderRow> {
        let Some(selected) = &self.bulk.selected else {
            return Vec::new();
        };
        if selected.is_empty() {
            return Vec::new();
        }
        self.groups
            .iter()
            .flat_map(|group| &group.folders)
            .filter(|folder| {
                self.rows
                    .iter()
                    .filter(|row| selected.contains(&row.data.id))
                    .all(|row| can_move_message(&row.data, &folder.data))
            })
            .collect()
    }

    /// Фиксирует выбранные UUID и точную цель команды при нажатии.
    fn submit_bulk(&mut self, action: MessageAction, cx: &mut Context<Self>) {
        let Some(selected) = &self.bulk.selected else {
            return;
        };
        if let MessageAction::Move(id) = action
            && !self
                .bulk_destinations()
                .iter()
                .any(|folder| folder.data.id == id)
        {
            return;
        }
        let targets = self
            .rows
            .iter()
            .filter(|row| {
                selected.contains(&row.data.id) && !self.message_write_blocked(row.data.id)
            })
            .map(|row| BatchTarget {
                id: row.data.id,
                subject: row.data.subject.clone(),
            })
            .collect();
        self.run_bulk(
            targets,
            BatchResult {
                action,
                attempt: Uuid::new_v4(),
                confirmed: Vec::new(),
                failures: Vec::new(),
            },
            cx,
        );
    }

    /// Повторяет только временные и неопределённые исходы первоначальной команды.
    fn retry_bulk(&mut self, cx: &mut Context<Self>) {
        let Some(mut result) = self.bulk.result.take() else {
            return;
        };
        let targets = result.take_retries(|id| self.changes.message_failure(id));
        if targets.is_empty() {
            self.bulk.result = Some(result);
            return;
        }
        self.run_bulk(targets, result, cx);
    }

    /// Запускает одну очередь одиночных команд и сверяет общий список после последнего ответа.
    fn run_bulk(
        &mut self,
        targets: Vec<BatchTarget>,
        mut result: BatchResult,
        cx: &mut Context<Self>,
    ) {
        if targets.is_empty() || self.bulk.running {
            return;
        }
        self.clear_bulk_selection();
        self.bulk.running = true;
        self.bulk.result = None;
        self.bulk.showing_results = false;
        for target in &targets {
            self.changes.begin_message_write(target.id);
        }
        self.update_reader_controls(cx);
        cx.notify();
        let runtime = self.runtime.clone();
        let change = self.change_event(None);
        let action = result.action;
        let attempt = result.attempt;
        cx.spawn(async move |view, cx| {
            for target in targets {
                let id = target.id;
                let change = crate::gpui_client::runtime::MailChange {
                    message: Some(id),
                    ..change.clone()
                };
                let reply = runtime
                    .write_mail(
                        change,
                        move |mail, AccountSession { owner, generation }| async move {
                            mail.change_message(&owner, generation, id, action).await
                        },
                    )
                    .await;
                let reply = Problem::result(reply);
                let outcome = reply.as_ref().map(|_| ()).map_err(|problem| *problem);
                result.record(target, outcome);
                let _ = view.update(cx, |page, cx| {
                    let _ = page.record_message_result(id, attempt, action, reply, cx);
                });
            }
            let _ = view.update(cx, |page, cx| {
                page.bulk.running = false;
                page.bulk.result = Some(result);
                page.refresh_folders(cx);
                page.load_list(ListRequest::Refresh, cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Возвращает число отмеченных строк, пока открыт режим выбора.
    pub(super) fn bulk_selected_count(&self) -> Option<usize> {
        self.bulk.selected.as_ref().map(HashSet::len)
    }

    /// Ставит переключатель режима выбора рядом с фильтрами списка.
    pub(super) fn bulk_toggle(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        if self.rows.is_empty() || self.bulk.running {
            return None;
        }
        let selecting = self.bulk.selected.is_some();
        let view = cx.weak_entity();
        Some(render_select_mode(
            "mail-bulk-toggle",
            palette,
            self.language.tr(if selecting {
                "mail.inbox.cancel"
            } else {
                "mail.inbox.select"
            }),
            &self.bulk.toggle_focus,
            selecting || self.selectable_ids().next().is_some(),
            move |_, app| {
                let _ = view.update(app, |page, cx| {
                    if page.bulk.selected.is_some() {
                        page.clear_bulk_selection();
                    } else {
                        page.bulk.selected = Some(HashSet::new());
                    }
                    cx.notify();
                });
            },
        ))
    }

    /// Помещает выбор всех загруженных строк рядом со счётчиком выбора.
    pub(super) fn bulk_select_all(
        &self,
        palette: Palette,
        cx: &mut Context<Self>,
    ) -> Option<Stateful<Div>> {
        let selected = self.bulk.selected.as_ref()?;
        let available = self.selectable_ids().count();
        let all = !selected.is_empty() && selected.len() == available;
        let all_key = if all {
            "mail.page.clearSelection"
        } else {
            "mail.page.selectLoaded"
        };
        let view = cx.weak_entity();
        Some(render_select_all(
            "mail-bulk-all",
            palette,
            self.language.tr(all_key),
            &self.bulk.all_focus,
            (all || selected.is_empty()).then_some(all),
            available > 0,
            move |_, app| {
                let _ = view.update(app, Self::toggle_all_loaded);
            },
        ))
    }

    /// Показывает команды режима выбора и итог, пока пользователь остаётся в почте.
    pub(super) fn bulk_toolbar(&self, palette: Palette, cx: &mut Context<Self>) -> Option<Div> {
        if self.bulk.selected.is_none() && !self.bulk.running && self.bulk.result.is_none() {
            return None;
        }
        let mut bar = div().flex_none().flex().flex_col().gap(px(8.));
        let mut controls = div().flex().flex_wrap().items_center().gap_1();
        let mut details = None;
        if let Some(selected) = &self.bulk.selected {
            let destinations = self.bulk_destinations();
            let move_to = |kind| {
                // При неоднозначном назначении пользователь выбирает папку по имени в меню.
                let mut matches = destinations
                    .iter()
                    .filter(|folder| folder.data.kind == kind);
                matches
                    .next()
                    .filter(|_| matches.next().is_none())
                    .map(|folder| MessageAction::Move(folder.data.id))
            };
            let [archive, spam, trash] = [
                (
                    "mail-bulk-archive",
                    "mail.inbox.archive",
                    Icon::MailInventory,
                    move_to(FolderKind::Archive),
                    5,
                ),
                (
                    "mail-bulk-spam",
                    "mail.inbox.spam",
                    Icon::MailReport,
                    move_to(FolderKind::Spam),
                    6,
                ),
                (
                    "mail-bulk-trash",
                    "mail.page.trashMessage",
                    Icon::MailDelete,
                    self.bulk_trash_action(selected),
                    7,
                ),
            ]
            .map(|(id, key, icon, action, index)| {
                self.bulk_action_button(
                    id,
                    icon,
                    key,
                    &self.bulk.action_focus[index],
                    action.is_some(),
                    palette,
                    cx,
                    move |page, cx| {
                        if let Some(action) = action {
                            page.submit_bulk(action, cx);
                        }
                    },
                )
            });
            let mut left = toolbar::action_group().child(archive);
            let mut right = toolbar::action_group();
            for (index, (id, key, icon, action)) in [
                (
                    "mail-bulk-read",
                    "mail.inbox.markRead",
                    Icon::Envelope,
                    MessageAction::Read(true),
                ),
                (
                    "mail-bulk-unread",
                    "mail.inbox.markUnread",
                    Icon::Envelope,
                    MessageAction::Read(false),
                ),
                (
                    "mail-bulk-star",
                    "mail.reader.star",
                    Icon::MailStar,
                    MessageAction::Star(true),
                ),
                (
                    "mail-bulk-unstar",
                    "mail.reader.unstar",
                    Icon::Star,
                    MessageAction::Star(false),
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let control = self.bulk_action_button(
                    id,
                    icon,
                    key,
                    &self.bulk.action_focus[index],
                    !selected.is_empty(),
                    palette,
                    cx,
                    move |page, cx| page.submit_bulk(action, cx),
                );
                if index < 2 {
                    left = left.child(control.when(index == 1, |button| {
                        toolbar::with_unread_dot(button, palette, !selected.is_empty())
                    }));
                } else {
                    right = right.child(control);
                }
            }
            left = left.child(spam).child(trash).child(self.bulk_action_button(
                "mail-bulk-move",
                Icon::Folder,
                "mail.page.move",
                &self.bulk.action_focus[4],
                !destinations.is_empty(),
                palette,
                cx,
                |page, cx| {
                    page.bulk.choosing_folder = !page.bulk.choosing_folder;
                    cx.notify();
                },
            ));
            bar = bar.child(toolbar::action_bar(left, right));
            if self.bulk.choosing_folder {
                let mut folders = div().flex().flex_wrap().gap_1();
                for folder in destinations {
                    let id = folder.data.id;
                    folders = folders.child(self.bulk_button(
                        format!("mail-bulk-move-{id}"),
                        &folder.data.name,
                        &folder.move_focus,
                        true,
                        palette,
                        cx,
                        move |page, cx| page.submit_bulk(MessageAction::Move(id), cx),
                    ));
                }
                bar = bar.child(folders);
            }
        }
        if self.bulk.running {
            controls = controls.child(label(
                palette,
                TextRole::Caption,
                self.language.tr("mail.page.bulkWorking"),
            ));
        } else if let Some(result) = &self.bulk.result {
            let mut failed = 0;
            let mut unknown = 0;
            let mut superseded = 0;
            let mut can_retry = false;
            for (target, problem) in &result.failures {
                if !result.still_current(*problem, self.changes.message_failure(target.id)) {
                    superseded += 1;
                } else {
                    can_retry |= problem.retryable();
                    if *problem == Problem::Unknown {
                        unknown += 1;
                    } else {
                        failed += 1;
                    }
                }
            }
            for (key, count) in [
                ("mail.page.bulkConfirmed", result.confirmed.len()),
                ("mail.page.bulkFailed", failed),
                ("mail.page.bulkUnknown", unknown),
                ("mail.page.bulkSuperseded", superseded),
            ] {
                if count == 0 {
                    continue;
                }
                controls = controls.child(label(
                    palette,
                    TextRole::Caption,
                    format!("{} {count}", self.language.tr(key)),
                ));
            }
            if can_retry {
                controls = controls.child(self.bulk_button(
                    "mail-bulk-retry",
                    self.language.tr("mail.page.bulkRetry"),
                    &self.bulk.retry_focus,
                    true,
                    palette,
                    cx,
                    Self::retry_bulk,
                ));
            }
            let details_key = if self.bulk.showing_results {
                "mail.page.bulkHideResults"
            } else {
                "mail.page.bulkShowResults"
            };
            controls = controls.child(self.bulk_button(
                "mail-bulk-results",
                self.language.tr(details_key),
                &self.bulk.details_focus,
                true,
                palette,
                cx,
                |page, cx| {
                    page.bulk.showing_results = !page.bulk.showing_results;
                    cx.notify();
                },
            ));
            if self.bulk.showing_results {
                details = Some(self.bulk_result_rows(result, palette));
            }
        }
        Some(bar.child(controls).children(details))
    }

    /// Разрешает общую команду корзины, когда все выбранные письма лежат в одной исходной папке.
    fn bulk_trash_action(&self, selected: &HashSet<Uuid>) -> Option<MessageAction> {
        let mut actions = self
            .rows
            .iter()
            .filter(|row| selected.contains(&row.data.id))
            .map(|row| self.trash_actions(&row.data).1);
        let action = actions.next().flatten()?;
        (matches!(action, MessageAction::Trash(_)) && actions.all(|next| next == Some(action)))
            .then_some(action)
    }

    /// Подключает команду над выбранными письмами к общей кнопке панели.
    #[allow(clippy::too_many_arguments)]
    fn bulk_action_button(
        &self,
        id: &'static str,
        icon: Icon,
        title_key: &'static str,
        focus: &FocusHandle,
        enabled: bool,
        palette: Palette,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let view = cx.weak_entity();
        toolbar::action_button(
            id,
            palette,
            icon,
            self.language.tr(title_key),
            Some(focus),
            enabled.then_some(move |_: &mut Window, app: &mut App| {
                let _ = view.update(app, |page, cx| action(page, cx));
            }),
        )
        .debug_selector(move || id.into())
    }

    /// Показывает тему каждого письма и фактический результат команды.
    fn bulk_result_rows(&self, result: &BatchResult, palette: Palette) -> Stateful<Div> {
        let outcomes = result
            .failures
            .iter()
            .map(|(target, problem)| {
                let status =
                    if result.still_current(*problem, self.changes.message_failure(target.id)) {
                        problem.key()
                    } else {
                        "mail.page.bulkSuperseded"
                    };
                (target, status)
            })
            .chain(
                result
                    .confirmed
                    .iter()
                    .map(|target| (target, "mail.page.bulkConfirmed")),
            );
        let mut rows = div()
            .id("mail-bulk-result-rows")
            .max_h(px(132.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap_1();
        for (target, status) in outcomes {
            let subject = if target.subject.is_empty() {
                self.language.tr("mail.page.noSubject")
            } else {
                &target.subject
            };
            rows = rows.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .min_w_0()
                    .child(label(palette, TextRole::Caption, subject.to_owned()).truncate())
                    .child(label(palette, TextRole::Caption, self.language.tr(status)).flex_none()),
            );
        }
        rows
    }

    /// Подключает мышь, Enter и пробел к действию массового выбора.
    fn bulk_button(
        &self,
        id: impl Into<String>,
        title: &str,
        focus: &FocusHandle,
        enabled: bool,
        palette: Palette,
        cx: &mut Context<Self>,
        action: impl Fn(&mut Self, &mut Context<Self>) + 'static,
    ) -> Stateful<Div> {
        let id = id.into();
        let mut button = Button::new(
            ElementId::from(gpui::SharedString::from(id.clone())),
            title.to_owned(),
        );
        button.appearance = ButtonAppearance::Ghost;
        button.disabled = !enabled;
        let view = cx.weak_entity();
        button
            .render(palette, Some(focus), move |_, app| {
                let _ = view.update(app, |page, cx| action(page, cx));
            })
            .debug_selector(move || id.clone().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Сохраняет успехи при неизвестном исходе и запускает повтор только безопасных команд.
    #[test]
    fn mail_bulk_retains_partial_results_and_retries_the_same_intent() {
        let ids = [1, 2, 3, 4, 5].map(Uuid::from_u128);
        let target = |id: Uuid| BatchTarget {
            id,
            subject: id.to_string(),
        };
        let attempt = Uuid::new_v4();
        let action = MessageAction::Read(false);
        let mut batch = BatchResult {
            action,
            attempt,
            confirmed: Vec::new(),
            failures: Vec::new(),
        };
        batch.record(target(ids[0]), Ok(()));
        batch.record(target(ids[1]), Err(Problem::Unknown));
        batch.record(target(ids[2]), Err(Problem::Forbidden));
        batch.record(target(ids[3]), Err(Problem::Temporary));
        batch.record(target(ids[4]), Ok(()));
        assert_eq!(batch.confirmed.len(), 2);
        // После ошибки массового Unread пользователь выбрал Read для того же письма.
        let latest = |id| match id {
            id if id == ids[1] => Some(MessageFailure {
                attempt,
                action,
                problem: Problem::Unknown,
            }),
            id if id == ids[2] => Some(MessageFailure {
                attempt,
                action,
                problem: Problem::Forbidden,
            }),
            id if id == ids[3] => Some(MessageFailure {
                attempt: Uuid::new_v4(),
                action: MessageAction::Read(true),
                problem: Problem::Temporary,
            }),
            _ => None,
        };
        let retried = batch.take_retries(latest);
        assert_eq!(
            retried.iter().map(|target| target.id).collect::<Vec<_>>(),
            [ids[1]]
        );
        assert_eq!(batch.action, action);
        batch.record(target(ids[1]), Ok(()));
        assert_eq!(batch.confirmed.len(), 3);
        assert!(!batch.still_current(Problem::Temporary, latest(ids[3])));
        assert!(batch.take_retries(latest).is_empty());
    }
}

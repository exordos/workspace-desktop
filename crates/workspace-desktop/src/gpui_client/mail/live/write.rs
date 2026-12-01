//! Передаёт команды почты рабочему потоку и сверяет экран после подтверждения.
//! Здесь находятся состояния отдельных писем, форма папки и перечитывание списка и счётчиков.

use gpui::{Entity, Window};
use tokio::sync::broadcast::error::RecvError;
use workspace_core::mail::{CreateFolder, can_move_message};

use crate::gpui_client::{
    runtime::MailChange,
    ui::{TextInput, TextInputSubmitted},
};

use super::{super::reader::ReaderActions, *};

/// Ожидаемая команда конкретного письма или причина, почему она ещё не подтверждена.
enum WriteState {
    Pending,                // Команда уже передана рабочему потоку.
    Failed(MessageFailure), // Исходное намерение для проверки и повтора.
}

/// Ошибка конкретной команды. Более новое действие вытесняет предыдущую попытку.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct MessageFailure {
    pub attempt: Uuid,         // Идентификатор одиночной или массовой записи.
    pub action: MessageAction, // Точная цель, которую можно повторить.
    pub problem: Problem,      // Причина отсутствия подтверждения.
}

/// Форма одной папки, сохраняющая клиентский UUID между запросами.
pub(super) struct FolderForm {
    pub mailbox: Option<Uuid>, // Внешний ящик или None для собственных папок Workspace.
    pub input: Entity<TextInput>, // Текущее имя, если его можно менять.
    id: Uuid,                  // UUID, по которому Core сверяет создание.
    submitted: Option<CreateFolder>, // Последние переданные поля, нужные при неопределённом исходе.
    pub pending: bool,         // Запись выполняется.
    pub problem: Option<Problem>, // Последний отказ, который видит эта форма.
}

impl FolderForm {
    /// Возвращает имя, которое осталось неизменным до подтверждения операции.
    pub(super) fn frozen_name(&self) -> Option<&str> {
        if self.pending || self.problem == Some(Problem::Unknown) {
            self.submitted.as_ref().map(|folder| folder.name.as_str())
        } else {
            None
        }
    }
}

/// Настройки команд одной страницы и ограниченные текущим экраном сверки.
pub(super) struct Changes {
    instance: Uuid,                      // Различает старую и новую страницы одного входа.
    messages: HashMap<Uuid, WriteState>, // Ожидание и ошибки у конкретных писем.
    pub form: Option<FolderForm>,        // None, если пользователь не создаёт папку.
    pub save_focus: FocusHandle,         // Фокус отправки текущей формы.
    pub cancel_focus: FocusHandle,       // Фокус закрытия текущей формы.
    pub refresh_focus: FocusHandle,      // Фокус повторного чтения счётчиков.
    pub folder_problem: Option<Problem>, // Ошибка серверной сверки без потери папок.
    folder_task: Option<Task<()>>,       // Чтение новых счётчиков.
    folder_revision: u64,                // Отличает последовательные сверки.
    folder_full: bool,                   // В следующей сверке нужны и ящики, и папки.
    reader_task: Option<Task<()>>,       // Проверка флагов карточки, изменённой с прошлой страницы.
    changes_task: Option<Task<()>>,      // Подписка на итог уже начатой команды.
}

impl Changes {
    /// Готовит пустые состояния и фокус формы для одного входа.
    pub(super) fn new(cx: &mut Context<LiveMail>) -> Self {
        Self {
            instance: Uuid::new_v4(),
            messages: HashMap::new(),
            form: None,
            save_focus: cx.focus_handle().tab_stop(true),
            cancel_focus: cx.focus_handle().tab_stop(true),
            refresh_focus: cx.focus_handle().tab_stop(true),
            folder_problem: None,
            folder_task: None,
            folder_revision: 0,
            folder_full: false,
            reader_task: None,
            changes_task: None,
        }
    }

    /// Указывает, есть ли уже команда для этого письма.
    pub(super) fn message_pending(&self, id: Uuid) -> bool {
        matches!(self.messages.get(&id), Some(WriteState::Pending))
    }

    /// Не разрешает новое намерение, пока исход предыдущей команды неизвестен.
    pub(super) fn message_write_blocked(&self, id: Uuid) -> bool {
        matches!(
            self.messages.get(&id),
            Some(
                WriteState::Pending
                    | WriteState::Failed(MessageFailure {
                        problem: Problem::Unknown,
                        ..
                    })
            )
        )
    }

    /// Возвращает последнее действующее намерение для повтора конкретного письма.
    pub(super) fn message_failure(&self, id: Uuid) -> Option<MessageFailure> {
        match self.messages.get(&id) {
            Some(WriteState::Failed(failure)) => Some(*failure),
            _ => None,
        }
    }

    /// Запоминает передачу записи и отменяет чтение прежних флагов карточки.
    pub(super) fn begin_message_write(&mut self, id: Uuid) {
        self.reader_task = None;
        self.messages.insert(id, WriteState::Pending);
    }
}

impl Group {
    /// Возвращает доступную связь новой папки, включая собственную область Workspace.
    pub(super) fn creation_scope(&self) -> Option<Option<Uuid>> {
        match &self.source {
            GroupSource::External(mailbox) if !mailbox.disabled => Some(Some(mailbox.id)),
            GroupSource::Workspace => Some(None),
            _ => None,
        }
    }
}

impl LiveMail {
    /// Принимает завершение команды, начатой с прежней страницы того же активного входа.
    pub(super) fn watch_changes(&mut self, cx: &mut Context<Self>) {
        let mut changes = self.runtime.mail_changes();
        self.changes.changes_task = Some(cx.spawn(async move |view, cx| {
            loop {
                let change = match changes.recv().await {
                    Ok(change) => Some(change),
                    Err(RecvError::Lagged(_)) => None,
                    Err(RecvError::Closed) => break,
                };
                if view
                    .update(cx, |page, cx| {
                        let message = if let Some(change) = change {
                            if change.session != page.session
                                || change.page == page.changes.instance
                            {
                                return;
                            }
                            if change.mailboxes {
                                page.refresh_folder_snapshot(true, cx);
                                return;
                            }
                            change.message
                        } else {
                            page.refresh_folder_snapshot(true, cx);
                            page.reading.as_ref().map(|reading| reading.id)
                        };
                        if let Some(id) = message {
                            page.refresh_open_message(id, true, cx);
                        }
                        page.refresh_folders(cx);
                        page.load_list(ListRequest::Refresh, cx);
                        page.refresh_drafts(cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    /// Передаёт читателю только доступные команды и подтверждённые флаги.
    pub(super) fn update_reader_controls(&self, cx: &mut Context<Self>) {
        let Some(summary) = self
            .reading
            .as_ref()
            .and_then(|reading| reading.summary.as_ref())
        else {
            return;
        };
        let (disabled, status, retry) = match self.changes.messages.get(&summary.id) {
            Some(WriteState::Pending) => (true, Some("mail.page.saving"), false),
            Some(WriteState::Failed(MessageFailure {
                action, problem, ..
            })) => (
                *problem == Problem::Unknown,
                Some(
                    if matches!(action, MessageAction::Restore(_)) && *problem == Problem::Invalid {
                        "mail.page.restoreUnavailable"
                    } else {
                        problem.key()
                    },
                ),
                problem.retryable(),
            ),
            None => (false, None, false),
        };
        let folders = self
            .groups
            .iter()
            .flat_map(|group| &group.folders)
            .filter(|folder| can_move_message(summary, &folder.data))
            .map(|folder| (folder.data.id, folder.data.name.clone()))
            .collect();
        let (archive, trash, delete) = self.trash_actions(summary);
        let delete_status = self.trash.status(summary.id);
        let verify_delete = self.trash.unknown(summary.id);
        let deleting = self.trash.pending(summary.id);
        self.reader.update(cx, |reader, cx| {
            reader.set_actions(
                summary.read,
                summary.starred,
                ReaderActions {
                    folders,
                    archive,
                    trash,
                    delete: delete && !disabled && !deleting,
                    verify_delete,
                    disabled: disabled || verify_delete || deleting,
                    status: delete_status.or(status),
                    retry: retry && !verify_delete && !deleting,
                    delivery: match summary.delivery_status {
                        workspace_core::mail::DeliveryStatus::Queued
                        | workspace_core::mail::DeliveryStatus::Sent
                        | workspace_core::mail::DeliveryStatus::Failed => {
                            Some(super::drafts::delivery_key(summary.delivery_status))
                        }
                        _ => None,
                    },
                },
                cx,
            );
        });
    }

    /// Проверяет намерение открытого письма и запускает новую команду.
    pub(super) fn change_open_message(&mut self, action: MessageAction, cx: &mut Context<Self>) {
        let Some(summary) = self
            .reading
            .as_ref()
            .and_then(|reading| reading.summary.as_ref())
        else {
            return;
        };
        if self.message_write_blocked(summary.id) {
            return;
        }
        if matches!(action, MessageAction::Trash(_) | MessageAction::Restore(_))
            && self.trash_actions(summary).1 != Some(action)
        {
            return;
        }
        if let MessageAction::Move(id) = action
            && !self
                .groups
                .iter()
                .flat_map(|group| &group.folders)
                .any(|folder| folder.data.id == id && can_move_message(summary, &folder.data))
        {
            return;
        }
        self.write_message(summary.id, action, cx);
    }

    /// Повторяет то же намерение, начиная с Core GET.
    pub(super) fn retry_open_change(&mut self, cx: &mut Context<Self>) {
        if let Some(id) = self.reading.as_ref().map(|reading| reading.id)
            && let Some(MessageFailure {
                action, problem, ..
            }) = self.changes.message_failure(id)
            && problem.retryable()
            && !self.trash.pending(id)
            && !self.trash.unknown(id)
        {
            self.write_message(id, action, cx);
        }
    }

    /// Сохраняет команду отдельно от чтения карточки и обновляет снимки на подтверждении.
    fn write_message(&mut self, id: Uuid, action: MessageAction, cx: &mut Context<Self>) {
        self.changes.begin_message_write(id);
        self.update_reader_controls(cx);
        let runtime = self.runtime.clone();
        let change = self.change_event(Some(id));
        let attempt = Uuid::new_v4();
        cx.spawn(async move |view, cx| {
            let result = runtime
                .write_mail(
                    change,
                    move |mail, AccountSession { owner, generation }| async move {
                        mail.change_message(&owner, generation, id, action).await
                    },
                )
                .await;
            let _ = view.update(cx, |page, cx| {
                if page
                    .record_message_result(id, attempt, action, Problem::result(result), cx)
                    .is_ok()
                {
                    page.refresh_folders(cx);
                    page.load_list(ListRequest::Refresh, cx);
                }
            });
        })
        .detach();
    }

    /// Применяет подтверждение или сохраняет точную команду для её проверки.
    pub(super) fn record_message_result(
        &mut self,
        id: Uuid,
        attempt: Uuid,
        action: MessageAction,
        result: Result<MessageDetails, Problem>,
        cx: &mut Context<Self>,
    ) -> Result<(), Problem> {
        let result = match result {
            Ok(message) => {
                self.changes.messages.remove(&id);
                if self
                    .reading
                    .as_ref()
                    .is_some_and(|reading| reading.id == id && reading.summary.is_none())
                {
                    self.reader_revision = self.reader_revision.wrapping_add(1);
                    self.reader_task = None;
                    self.apply_message_confirmation(message.summary.clone());
                    self.show_message(message, false, cx);
                } else {
                    self.apply_message_confirmation(message.summary);
                }
                Ok(())
            }
            Err(problem) => {
                self.changes.messages.insert(
                    id,
                    WriteState::Failed(MessageFailure {
                        attempt,
                        action,
                        problem,
                    }),
                );
                Err(problem)
            }
        };
        self.update_reader_controls(cx);
        cx.notify();
        result
    }

    /// Обновляет изменённую строку и флаги без замены открытого тела письма.
    fn apply_message_confirmation(&mut self, summary: MessageSummary) {
        let id = summary.id;
        self.clear_confirmed_failure(&summary);
        self.reconcile_delete_location(&summary);
        if let Some(reading) = &mut self.reading
            && reading.id == id
            && reading.summary.is_some()
        {
            reading.summary = Some(summary.clone());
        }
        if let Some(index) = self.rows.iter().position(|row| row.data.id == id) {
            let matches = self.list_query().is_some_and(|query| {
                let in_scope = match query.scope {
                    MessageScope::Folder(folder) => summary.folder_id == folder,
                    MessageScope::Mailbox(mailbox) => summary.mailbox_id == Some(mailbox),
                    MessageScope::WorkspaceOnly => summary.mailbox_id.is_none(),
                };
                in_scope
                    && query.read.is_none_or(|read| summary.read == read)
                    && query
                        .starred
                        .is_none_or(|starred| summary.starred == starred)
            });
            if matches {
                self.rows[index].data = summary;
            } else {
                self.rows.remove(index);
                self.row_ids.remove(&id);
                self.retain_visible_bulk_selection();
            }
        }
    }

    /// Убирает только ошибку команды, чей целевой результат уже виден в данных сервера.
    pub(super) fn clear_confirmed_failure(&mut self, summary: &MessageSummary) {
        if self
            .changes
            .message_failure(summary.id)
            .is_some_and(|failure| failure.action.is_applied(summary))
        {
            self.changes.messages.remove(&summary.id);
        }
    }

    /// Перечитывает флаги открытой карточки после команды с прежней страницы.
    pub(super) fn refresh_open_message(
        &mut self,
        id: Uuid,
        clear_absent: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(reading) = self.reading.as_ref().filter(|reading| reading.id == id) else {
            return;
        };
        if reading.summary.is_none() {
            self.fetch_card(id, false, cx);
            return;
        }
        let revision = self.reader_revision;
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        self.changes.reader_task = Some(cx.spawn(async move |view, cx| {
            let reply = runtime
                .request(move |services| async move {
                    services.mail.get_message(&owner, generation, id).await
                })
                .await;
            let _ = view.update(cx, |page, cx| {
                if page.reader_revision != revision
                    || page.changes.message_pending(id)
                    || page.trash.pending(id)
                {
                    return;
                }
                match Problem::result(reply) {
                    Ok(message) => {
                        if clear_absent {
                            page.sync_reader_attachments(id, &message.summary.attachment_urns, cx);
                        }
                        page.apply_message_confirmation(message.summary);
                        page.update_reader_controls(cx);
                        cx.notify();
                    }
                    Err(problem @ (Problem::Missing | Problem::Forbidden)) if clear_absent => {
                        if page.cancel_delete_confirmation() {
                            page.focus_reader = true;
                        }
                        page.reading = Some(Reading {
                            id,
                            load: Load::Failed(problem),
                            stamp: None,
                            summary: None,
                        });
                        page.clear_reader_attachments(cx);
                        page.reader.update(cx, |reader, cx| reader.clear(cx));
                        cx.notify();
                    }
                    _ => {}
                }
            });
        }));
    }

    /// Перечитывает счётчики и папки после записи, сохраняя прежние при сетевой ошибке.
    pub(super) fn refresh_folders(&mut self, cx: &mut Context<Self>) {
        self.refresh_folder_snapshot(false, cx);
    }

    /// Сверяет каталог и счётчики в одном порядке после записи или восстановления журнала.
    pub(super) fn refresh_folder_snapshot(&mut self, full: bool, cx: &mut Context<Self>) {
        if !matches!(self.directory, Load::Ready) {
            self.directory_task = None;
            self.load_directory(cx);
            return;
        }
        self.changes.folder_full |= full;
        let full = self.changes.folder_full;
        self.changes.folder_problem = None;
        self.changes.folder_revision = self.changes.folder_revision.wrapping_add(1);
        let revision = self.changes.folder_revision;
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        self.changes.folder_task = Some(cx.spawn(async move |view, cx| {
            let mut result = read_folder_snapshot(&runtime, session.clone(), full).await;
            if full && matches!(result, Err(Problem::Temporary)) {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(350))
                    .await;
                result = read_folder_snapshot(&runtime, session, full).await;
            }
            let _ = view.update(cx, |page, cx| {
                if page.changes.folder_revision != revision {
                    return;
                }
                page.changes.folder_task = None;
                match result {
                    Ok((mailboxes, folders)) => {
                        page.changes.folder_full = false;
                        if let Some(mailboxes) = mailboxes {
                            page.show_directory(mailboxes, folders, cx);
                        } else {
                            page.update_folders(folders, cx);
                        }
                    }
                    Err(problem) => page.changes.folder_problem = Some(problem),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Открывает форму создания для ящика с доступной записью.
    pub(super) fn open_folder_form(
        &mut self,
        mailbox: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .changes
            .form
            .as_ref()
            .is_some_and(|form| form.pending || form.problem == Some(Problem::Unknown))
        {
            return;
        }
        if !self
            .groups
            .iter()
            .any(|group| group.creation_scope() == Some(mailbox))
        {
            return;
        }
        let input = cx.new(|cx| {
            TextInput::new(
                "mail-folder-name",
                self.language.tr("mail.inbox.folderName"),
                false,
                cx,
            )
        });
        cx.subscribe(&input, |page, _, _: &TextInputSubmitted, cx| {
            page.submit_folder(cx)
        })
        .detach();
        input.read(cx).focus(window);
        self.changes.form = Some(FolderForm {
            mailbox,
            id: Uuid::new_v4(),
            input,
            submitted: None,
            pending: false,
            problem: None,
        });
        cx.notify();
    }

    /// Закрывает форму после явного отказа пользователя или ожидания.
    pub(super) fn close_folder_form(&mut self, cx: &mut Context<Self>) {
        if self.changes.form.as_ref().is_some_and(|form| !form.pending) {
            self.changes.form = None;
            cx.notify();
        }
    }

    /// Отправляет имя и повторно использует UUID этого намерения.
    pub(super) fn submit_folder(&mut self, cx: &mut Context<Self>) {
        let Some(form) = &mut self.changes.form else {
            return;
        };
        if form.pending {
            return;
        }
        let folder = CreateFolder {
            id: form.id,
            mailbox_id: form.mailbox,
            name: form
                .frozen_name()
                .unwrap_or_else(|| form.input.read(cx).text())
                .trim()
                .to_owned(),
        };
        if folder.name.is_empty() {
            form.problem = Some(Problem::Invalid);
            cx.notify();
            return;
        }
        form.submitted = Some(folder.clone());
        form.pending = true;
        form.problem = None;
        let id = folder.id;
        let runtime = self.runtime.clone();
        let change = self.change_event(None);
        cx.spawn(async move |view, cx| {
            let reply = runtime
                .write_mail(
                    change,
                    move |mail, AccountSession { owner, generation }| async move {
                        mail.create_folder(&owner, generation, &folder).await
                    },
                )
                .await;
            let _ = view.update(cx, |page, cx| {
                let Some(form) = page.changes.form.as_mut().filter(|form| form.id == id) else {
                    return;
                };
                match Problem::result(reply) {
                    Ok(folder) => {
                        page.changes.form = None;
                        page.insert_confirmed_folder(folder, cx);
                        page.refresh_folders(cx);
                    }
                    Err(problem) => {
                        form.pending = false;
                        form.problem = Some(problem);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Добавляет подтверждённую папку сразу, даже если последующая сверка недоступна.
    fn insert_confirmed_folder(&mut self, folder: Folder, cx: &mut Context<Self>) {
        let id = folder.id;
        if let Some(group) = self
            .groups
            .iter_mut()
            .find(|group| group.creation_scope() == Some(folder.mailbox_id))
            && !group.folders.iter().any(|row| row.data.id == id)
        {
            group.folders.push(FolderRow {
                data: folder,
                focus: cx.focus_handle().tab_stop(true),
                move_focus: cx.focus_handle().tab_stop(true),
            });
        }
        if self.folder.is_none() {
            self.select_folder(id, cx);
        }
        self.update_reader_controls(cx);
    }

    /// Записывает происхождение команды для доставки только подходящему входу.
    pub(super) fn change_event(&self, message: Option<Uuid>) -> MailChange {
        MailChange {
            session: self.session.clone(),
            page: self.changes.instance,
            message,
            mailboxes: false,
        }
    }
}

/// Читает счётчики и при полной сверке состояние внешних подключений.
async fn read_folder_snapshot(
    runtime: &RuntimeClient,
    session: AccountSession,
    full: bool,
) -> Result<(Option<Vec<Mailbox>>, Vec<Folder>), Problem> {
    let reply = runtime
        .request(move |services| async move {
            let mailboxes = if full {
                Some(
                    services
                        .mail
                        .list_mailboxes(&session.owner, session.generation)
                        .await?,
                )
            } else {
                None
            };
            let folders = services
                .mail
                .list_folders(&session.owner, session.generation)
                .await?;
            Ok((mailboxes, folders))
        })
        .await;
    Problem::result(reply)
}

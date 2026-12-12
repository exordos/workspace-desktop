//! Объединяет фоновые обновления каталога и списка, сохраняя последний подтверждённый результат.

use std::time::{Duration, Instant};

use crate::gpui_client::runtime::MailChange;

use super::*;

const COALESCE: Duration = Duration::from_millis(90);

/// Состав одной сверки после открытия, события или подтверждения записи.
#[derive(Clone, Copy, Default)]
pub(super) struct Refresh {
    pub full: bool,    // Нужно сверить внешние ящики вместе с папками.
    pub folders: bool, // Нужно сверить папки и счётчики.
    pub list: bool,    // Нужно сверить выбранную выдачу после папок.
}

impl Refresh {
    /// Возвращает состав полной сверки или обновления списка и его папок.
    pub(super) fn page(full: bool, list: bool) -> Self {
        Self {
            full,
            folders: full || list,
            list,
        }
    }

    /// Объединяет сигналы для ещё не начавшегося запроса.
    pub(super) fn merge(&mut self, other: Self) {
        self.full |= other.full;
        self.folders |= other.folders;
        self.list |= other.list;
    }
}

/// Отслеживает последнее чтение и не даёт фоновой сверке прерывать предыдущую.
pub(super) struct Reconciliation {
    pub operation: Uuid, // Связывает восстановление и чтения одного открытия в журнале.
    pub full_confirmed: Option<Instant>, // Когда подтвердился каталог внешних ящиков.
    pub list_confirmed: Option<Instant>, // Когда подтверждены начальные страницы текущей выдачи.
    pub pending: Refresh, // Сигналы до запуска или во время предыдущего прохода.
    pub active: Option<Refresh>, // Запущенный проход до завершения его последнего чтения.
    pub local_dirty: Refresh, // Запись сообщила об изменении до ответа исходной странице.
    pub retry: Refresh,  // Состав прохода, остановленного ошибкой каталога.
    timer: Option<Task<()>>, // Пауза для объединения близких сигналов.
    task: Option<Task<()>>, // Чтение папок текущего прохода.
}

impl Default for Reconciliation {
    /// Заводит метки и идентификатор для нового открытия.
    fn default() -> Self {
        Self {
            operation: Uuid::new_v4(),
            full_confirmed: None,
            list_confirmed: None,
            pending: Refresh::default(),
            active: None,
            local_dirty: Refresh::default(),
            retry: Refresh::default(),
            timer: None,
            task: None,
        }
    }
}

impl Reconciliation {
    /// Запоминает успешное полное чтение каталога по монотонным часам.
    pub(super) fn directory_confirmed(&mut self) {
        self.full_confirmed = Some(Instant::now());
    }
}

impl LiveMail {
    /// Принимает события сервера и обновляет только затронутые части страницы.
    pub(in crate::gpui_client) fn refresh_from_server(
        &mut self,
        directory: bool,
        list: bool,
        drafts: bool,
        recheck_open: bool,
        messages: &HashSet<Uuid>,
        cx: &mut Context<Self>,
    ) {
        self.queue_reconciliation(Refresh::page(directory, list), cx);
        if drafts {
            self.refresh_drafts(cx);
        }
        if let Some(id) = self.reading.as_ref().map(|reading| reading.id)
            && (recheck_open || messages.contains(&id))
        {
            self.refresh_open_message(id, true, cx);
        }
    }

    /// Применяет завершение команды, начатой из другого экземпляра страницы.
    pub(in crate::gpui_client) fn apply_local_change(
        &mut self,
        change: &MailChange,
        cx: &mut Context<Self>,
    ) {
        if change.session != self.session {
            return;
        }
        if change.page == self.changes.instance {
            // Результат исходная страница применит сама. Если её закроют раньше,
            // снимок всё равно запомнит уже полученный сигнал.
            self.reconciliation
                .local_dirty
                .merge(Refresh::page(change.mailboxes, true));
            return;
        }
        if let Some(id) = change.message {
            self.refresh_open_message(id, true, cx);
        }
        self.queue_reconciliation(Refresh::page(change.mailboxes, true), cx);
        self.refresh_drafts(cx);
    }

    /// Сверяет папки после создания и повторяет состав прохода, остановленного ошибкой.
    pub(super) fn refresh_folders(&mut self, cx: &mut Context<Self>) {
        self.queue_reconciliation(
            Refresh {
                folders: true,
                ..Refresh::default()
            },
            cx,
        );
    }

    /// Сверяет каталог и список после изменения почтовых данных.
    pub(super) fn refresh_after_write(&mut self, full: bool, cx: &mut Context<Self>) {
        self.queue_reconciliation(Refresh::page(full, true), cx);
    }

    /// Накапливает сигналы для следующего прохода.
    pub(super) fn queue_reconciliation(&mut self, refresh: Refresh, cx: &mut Context<Self>) {
        if refresh.folders {
            self.reconciliation.pending.merge(refresh);
            self.reconciliation
                .pending
                .merge(std::mem::take(&mut self.reconciliation.retry));
            self.schedule_reconciliation(cx);
        }
    }

    /// Начинает очередное чтение после паузы и завершения предыдущих сетевых операций.
    pub(super) fn schedule_reconciliation(&mut self, cx: &mut Context<Self>) {
        let state = &mut self.reconciliation;
        if state.active.is_some()
            || state.timer.is_some()
            || self.directory_task.is_some()
            || self.list_task.is_some()
            || !state.pending.folders
        {
            return;
        }
        state.timer = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(COALESCE).await;
            let _ = view.update(cx, |page, cx| {
                page.reconciliation.timer = None;
                page.start_reconciliation(cx);
            });
        }));
    }

    /// Сверяет каталог перед списком, чтобы не читать папку, которая уже исчезла.
    fn start_reconciliation(&mut self, cx: &mut Context<Self>) {
        if self.directory_task.is_some()
            || self.list_task.is_some()
            || !self.reconciliation.pending.folders
        {
            return;
        }
        let mut refresh = std::mem::take(&mut self.reconciliation.pending);
        refresh.merge(std::mem::take(&mut self.reconciliation.local_dirty));
        self.reconciliation.active = Some(refresh);
        self.changes.folder_problem = None;
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        let full = refresh.full || !matches!(self.directory, Load::Ready);
        let operation = self.reconciliation.operation;
        let list_revision = self.list_revision;
        self.reconciliation.task = Some(cx.spawn(async move |view, cx| {
            let mut result = read_directory(&runtime, session.clone(), full).await;
            if full && matches!(result, Err(Problem::Temporary)) {
                // Полное чтение может попасть в короткую задержку после изменения ящика.
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                result = read_directory(&runtime, session, true).await;
            }
            let _ = view.update(cx, |page, cx| {
                page.reconciliation.task = None;
                log::debug!("Почта: операция={operation} этап=каталог полная_сверка={full}");
                match result {
                    Ok((Some(mailboxes), folders)) => {
                        page.reconciliation.directory_confirmed();
                        page.show_directory(mailboxes, folders, cx);
                        page.reconcile_list(list_revision, cx);
                    }
                    Ok((None, folders)) => {
                        page.update_folders(folders, cx);
                        page.reconcile_list(list_revision, cx);
                    }
                    Err(problem) => {
                        page.reconciliation.active = None;
                        if problem.invalidates_data() {
                            page.invalidate_directory(problem, cx);
                        } else {
                            if page.reconciliation.pending.folders {
                                page.reconciliation.pending.merge(refresh);
                            } else {
                                page.reconciliation.retry.merge(refresh);
                            }
                            if matches!(page.directory, Load::Ready) {
                                page.changes.folder_problem = Some(problem);
                            } else {
                                page.directory = Load::Failed(problem);
                            }
                        }
                        page.schedule_reconciliation(cx);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Сохраняет начатое чтение новой папки или перечитывает прежнюю выдачу.
    fn reconcile_list(&mut self, previous_revision: u64, cx: &mut Context<Self>) {
        if self.list_task.is_some() {
            return;
        }
        if self.list_revision == previous_revision
            && self.reconciliation.active.is_some_and(|active| active.list)
            && self.list_query().is_some()
        {
            let request = if self.loaded_pages > 0 {
                ListRequest::Refresh
            } else {
                ListRequest::First
            };
            self.load_list(request, cx);
        } else {
            self.finish_list_reconciliation(cx);
        }
    }

    /// Завершает текущий проход и разрешает один следующий с накопленными сигналами.
    pub(super) fn finish_list_reconciliation(&mut self, cx: &mut Context<Self>) {
        // При ручной смене папки чтение списка может завершиться раньше фонового чтения папок.
        if self.reconciliation.task.is_none() {
            self.reconciliation.active = None;
            self.schedule_reconciliation(cx);
        }
    }

    /// Снимает данные страницы после отказа в доступе к сводке этого входа.
    pub(in crate::gpui_client) fn revoke_page_access(&mut self, cx: &mut Context<Self>) {
        self.invalidate_directory(Problem::Forbidden, cx);
        cx.notify();
    }

    /// Снимает папки, выбор, открытое письмо и список после отказа в доступе.
    pub(super) fn invalidate_directory(&mut self, problem: Problem, cx: &mut Context<Self>) {
        self.directory_task = None;
        self.directory = Load::Failed(problem);
        self.groups.clear();
        self.folder = None;
        self.starred_scope = None;
        self.reconciliation.full_confirmed = None;
        self.reconciliation.active = None;
        self.reconciliation.task = None;
        self.reconciliation.timer = None;
        self.reconciliation.local_dirty = Refresh::default();
        self.reconciliation.pending = Refresh::default();
        self.reconciliation.retry = Refresh::default();
        self.changes.revoke_access();
        self.close_mailbox_form(cx);
        self.revoke_drafts(cx);
        self.invalidate_list(cx);
    }

    /// Снимает строки и курсор выдачи, доступ к которой отклонён.
    pub(super) fn invalidate_list(&mut self, cx: &mut Context<Self>) {
        self.close_reader(false, cx);
        self.clear_bulk_selection();
        self.list_task = None;
        self.list_revision = self.list_revision.wrapping_add(1);
        self.rows.clear();
        self.row_ids.clear();
        self.next = None;
        self.loaded_pages = 0;
        self.reconciliation.list_confirmed = None;
    }
}

/// Читает ящики и папки в одном порядке от имени того же входа.
pub(super) async fn read_directory(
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

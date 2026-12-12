//! Загружает почту выбранного входа и хранит состояние открытой страницы.
//! Здесь связаны рабочий поток, папки, страницы списка и выбор письма.

mod attachments;
mod background;
mod bulk;
mod connections;
mod drafts;
mod mailbox_form;
mod snapshot;
mod trash;
mod view;
mod write;

use std::{
    collections::{HashMap, HashSet},
    num::NonZeroU32,
};

use gpui::{
    AppContext, Context, Entity, EventEmitter, FocusHandle, Pixels, Point, ScrollHandle,
    SharedString, Task, point, px,
};
use uuid::Uuid;
use workspace_core::{
    auth::{AuthError, IamError},
    mail::{
        Folder, FolderKind, MailError, Mailbox, MessageAction, MessageDetails, MessagePageMarker,
        MessageQuery, MessageScope, MessageSummary,
    },
    storage::HistoryTime,
};

use crate::gpui_client::{
    Language,
    contracts::AccountSession,
    runtime::{RequestError, RuntimeClient},
};

use super::reader::{MailReader, ReaderEvent};
use background::Reconciliation;
pub(in crate::gpui_client) use snapshot::MailPageSnapshot;
use write::Changes;

const PAGE_SIZE: NonZeroU32 = NonZeroU32::new(30).unwrap();

/// Подтверждённая отправка письма, готовая для показа в оболочке окна.
pub(in crate::gpui_client) struct LiveMailSendFeedback {
    pub message: SharedString, // Локализованное сообщение без данных письма или аккаунта.
}

impl EventEmitter<LiveMailSendFeedback> for LiveMail {}

/// Описывает состояние чтения каталога, страницы или отдельного письма.
#[derive(Clone, Copy)]
enum Load {
    Loading,         // Выполняется запрос.
    Ready,           // Данные доступны, выборка может быть пустой.
    Failed(Problem), // Запрос завершился ошибкой.
}

/// Причина сбоя и возможный следующий шаг на экране.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Problem {
    Session,    // Сессия не готова или токен не принят.
    Forbidden,  // Сервер отказал в доступе.
    Missing,    // Папка или письмо больше не существует.
    Temporary,  // Можно повторить тот же запрос.
    Refresh,    // Продолжение устарело, нужна первая страница.
    Invalid,    // Данные команды надо исправить.
    Conflict,   // Ресурс изменился или название папки уже занято.
    Unknown,    // Сервер мог выполнить команду, подтверждения пока нет.
    Unexpected, // Сервер или рабочий поток вернул неподходящий результат.
}

impl Problem {
    /// Преобразует сетевой результат в ошибку без тела ответа и токена.
    fn result<T>(reply: Result<Result<T, MailError>, RequestError>) -> Result<T, Self> {
        match reply {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(
                MailError::Unauthorized
                | MailError::Auth(
                    AuthError::SessionUnavailable
                    | AuthError::ReauthenticationRequired
                    | AuthError::LogoutPending,
                ),
            )) => Err(Self::Session),
            Ok(Err(MailError::Forbidden)) => Err(Self::Forbidden),
            Ok(Err(MailError::NotFound)) => Err(Self::Missing),
            Ok(Err(MailError::Validation)) => Err(Self::Invalid),
            Ok(Err(MailError::Conflict)) => Err(Self::Conflict),
            Ok(Err(MailError::UnknownWrite)) => Err(Self::Unknown),
            Ok(Err(
                MailError::Temporary | MailError::Auth(AuthError::Iam(IamError::Temporary)),
            ))
            | Ok(Err(MailError::Busy))
            | Err(RequestError::Busy) => Err(Self::Temporary),
            _ => Err(Self::Unexpected),
        }
    }

    /// Проверяет, нужно ли удалить данные, доступ к которым отклонён.
    fn invalidates_data(self) -> bool {
        matches!(
            self,
            Self::Session | Self::Forbidden | Self::Missing | Self::Invalid
        )
    }

    /// Разрешает повтор там, где тот же запрос может завершиться при следующей попытке.
    fn retryable(self) -> bool {
        matches!(self, Self::Temporary | Self::Refresh | Self::Unknown)
    }

    /// Возвращает перевод причины без раскрытия серверного сообщения.
    fn key(self) -> &'static str {
        match self {
            Self::Session => "mail.page.sessionUnavailable",
            Self::Forbidden => "mail.page.forbidden",
            Self::Missing => "mail.page.missing",
            Self::Temporary => "mail.page.temporary",
            Self::Refresh => "mail.page.listChanged",
            Self::Invalid => "mail.page.validation",
            Self::Conflict => "mail.page.conflict",
            Self::Unknown => "mail.page.unknownWrite",
            Self::Unexpected => "mail.page.failed",
        }
    }
}

/// Заголовок ящика и его доступные папки в боковой панели.
struct Group {
    source: GroupSource,        // Принадлежность помещённых сюда папок.
    folders: Vec<FolderRow>,    // Реальные папки на сервере в полученном порядке.
    expanded: bool,             // Пользователь раскрыл группу.
    focus: FocusHandle,         // Фокус заголовка при обходе.
    add_focus: FocusHandle,     // Фокус кнопки создания пользовательской папки.
    starred_focus: FocusHandle, // Фокус перехода в избранное этого ящика.
}

/// Определяет подпись группы и приоритет открытия её первой папки.
enum GroupSource {
    External(Mailbox), // Ящик, возвращённый сервером вместе с состоянием.
    Workspace,         // Папки без привязки к внешнему ящику.
    Other,             // Сервер вернул папки, но не вернул их ящик.
}

/// Папка вместе с её фокусом в текущем списке.
struct FolderRow {
    data: Folder,            // Данные и счётчик из Core.
    move_focus: FocusHandle, // Фокус этой папки как назначения массового переноса.
    focus: FocusHandle,      // Фокус строки при обходе.
}

/// Одно письмо с фокусом, который сохраняется при возвращении из читателя.
struct Row {
    data: MessageSummary, // Строка страницы из Core.
    focus: FocusHandle,   // Фокус конкретного письма.
}

/// Текущий просмотр письма и этап запроса карточки.
struct Reading {
    id: Uuid,                        // UUID выбранного письма.
    load: Load,                      // Состояние чтения карточки.
    stamp: Option<HistoryTime>,      // Серверное время для подписи при смене языка.
    summary: Option<MessageSummary>, // Подтверждённые флаги и принадлежность открытого письма.
}

/// Указывает, какую часть уже открытой папки читает запрос.
#[derive(Clone, Copy, Eq, PartialEq)]
enum ListRequest {
    First,   // Новая папка или фильтр, прежние строки больше не подходят.
    More,    // Продолжение с текущего маркера.
    Refresh, // Заново сверяет загруженные страницы, пока старые строки остаются видимыми.
}

/// Полученный набор страниц для одного запроса.
struct ListSnapshot {
    messages: Vec<MessageSummary>,   // Строки в общем серверном порядке.
    next: Option<MessagePageMarker>, // Маркер после последней страницы.
    pages: u32,                      // Число прочитанных страниц, включая пустую.
}

/// Страница почты одного входа. Оболочка создаёт новый экземпляр при смене входа.
pub(in crate::gpui_client) struct LiveMail {
    runtime: RuntimeClient,                    // Очередь штатных запросов окна.
    session: AccountSession,                   // Владелец и поколение всех запросов этой страницы.
    language: Language,                        // Язык окна для выбранного аккаунта.
    directory: Load,                           // Состояние общего списка ящиков и папок.
    groups: Vec<Group>,                        // Группы, которые можно открыть в боковой панели.
    folder: Option<Uuid>,                      // UUID выбранной физической папки.
    starred_scope: Option<MessageScope>, // Избранное выбранного ящика поверх физических папок.
    unread_only: bool,                   // Фильтр текущего списка.
    rows: Vec<Row>,                      // Уже полученные письма в порядке сервера.
    row_ids: HashSet<Uuid>,              // Идентификаторы для устранения дублей при догрузке.
    next: Option<MessagePageMarker>,     // Маркер продолжения текущей выдачи.
    list: Load,                          // Состояние первой или следующей страницы.
    loaded_pages: u32,                   // Сколько страниц сверить после изменения.
    list_retry: ListRequest,             // Сохраняет тип предыдущего запроса для повтора.
    list_revision: u64,                  // Отличает повтор запроса, смену папки и фильтра.
    list_scroll: ScrollHandle,           // Прокрутка списка в пределах папки и фильтра.
    saved_offset: Point<Pixels>,         // Положение списка перед открытием письма.
    restore_focus: Option<Uuid>,         // Строка, куда нужно вернуть клавиатурный фокус.
    focus_reader: bool,                  // Передаст фокус на Back при открытии.
    reading: Option<Reading>,            // None, пока показан список.
    reader: Entity<MailReader>,          // Общий компонент чтения без демонстрационных действий.
    reader_revision: u64,                // Отличает разные открытия, повторы и Back.
    filter_focus: [FocusHandle; 2],      // Фокус переключателей всех и непрочитанных писем.
    directory_focus: FocusHandle,        // Фокус повтора загрузки папок.
    list_focus: FocusHandle,             // Фокус догрузки или повтора списка.
    retry_focus: FocusHandle,            // Фокус повтора карточки.
    back_focus: FocusHandle,             // Фокус возврата до загрузки карточки.
    reconciliation: Reconciliation,      // Метки свежести и очередь одной фоновой сверки.
    directory_task: Option<Task<()>>,    // Отменяемое чтение каталога одного входа.
    list_task: Option<Task<()>>,         // Отменяемое чтение страницы списка.
    reader_task: Option<Task<()>>,       // Отменяемое чтение карточки.
    changes: Changes,                    // Ожидающие изменения и фоновые сверки.
    bulk: bulk::Bulk,                    // Выделение строк и результат массовой команды.
    trash: trash::Trash,                 // Подтверждение и результат окончательного удаления.
    drafts: drafts::Drafts,              // Редактор, список и очередь серверных черновиков.
    connections: connections::Connections, // Подключение и состояние внешних ящиков.
    attachments: attachments::PageAttachments, // Загрузка файлов страницы и проверенные карточки.
}

impl LiveMail {
    /// Восстанавливает подтверждённые данные входа или начинает холодную загрузку.
    pub(in crate::gpui_client) fn new(
        runtime: RuntimeClient,
        session: AccountSession,
        language: Language,
        snapshot: Option<MailPageSnapshot>,
        cx: &mut Context<Self>,
    ) -> Self {
        let back_focus = cx.focus_handle().tab_stop(true);
        let reader = cx.new(|cx| MailReader::live(language, back_focus.clone(), cx));
        cx.subscribe(&reader, |page, _, event, cx| match event {
            ReaderEvent::Back => page.close_reader(true, cx),
            ReaderEvent::Change(action) => page.change_open_message(*action, cx),
            ReaderEvent::RetryChange => page.retry_open_change(cx),
            ReaderEvent::PermanentDelete(id) => page.open_delete_confirmation(*id, cx),
            ReaderEvent::Compose(request) => page.answer_message(request, cx),
            _ => page.handle_attachment_event(event, cx),
        })
        .detach();
        let focus = |cx: &mut Context<Self>| cx.focus_handle().tab_stop(true);
        let mut page = Self {
            runtime,
            session,
            language,
            reader,
            directory: Load::Loading,
            groups: Vec::new(),
            folder: None,
            starred_scope: None,
            unread_only: false,
            rows: Vec::new(),
            row_ids: HashSet::new(),
            next: None,
            list: Load::Ready,
            loaded_pages: 0,
            list_retry: ListRequest::First,
            list_revision: 0,
            list_scroll: ScrollHandle::new(),
            saved_offset: point(px(0.), px(0.)),
            restore_focus: None,
            focus_reader: false,
            reading: None,
            reader_revision: 0,
            filter_focus: [focus(cx), focus(cx)],
            directory_focus: focus(cx),
            list_focus: focus(cx),
            retry_focus: focus(cx),
            back_focus,
            reconciliation: Reconciliation::default(),
            directory_task: None,
            list_task: None,
            reader_task: None,
            changes: Changes::new(cx),
            bulk: bulk::Bulk::new(cx),
            trash: trash::Trash::new(cx),
            drafts: drafts::Drafts::new(language, cx),
            connections: connections::Connections::new(cx),
            attachments: Default::default(),
        };
        if !page.restore_snapshot(snapshot, cx) {
            page.load_directory(cx);
        }
        page
    }

    /// Возвращает адрес входа, с которым работает эта страница.
    pub(in crate::gpui_client) fn session(&self) -> &AccountSession {
        &self.session
    }

    /// Возвращает ID загруженных строк в порядке прокрутки.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_row_ids(&self) -> Vec<Uuid> {
        self.rows.iter().map(|row| row.data.id).collect()
    }

    /// Проверяет, что текущая страница списка применилась, включая пустой результат.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_list_ready(&self) -> bool {
        matches!(self.directory, Load::Ready)
            && matches!(self.list, Load::Ready)
            && self.list_task.is_none()
    }

    /// Возвращает выбранное письмо и доступность полной карточки.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_reading(&self) -> Option<(Uuid, bool)> {
        self.reading
            .as_ref()
            .map(|reading| (reading.id, matches!(reading.load, Load::Ready)))
    }

    /// Читает флаги и папку подтверждённой карточки.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_message_status(&self) -> Option<(bool, bool, Uuid)> {
        self.reading
            .as_ref()?
            .summary
            .as_ref()
            .map(|message| (message.read, message.starred, message.folder_id))
    }

    /// Проверяет, что клавиатурный фокус вернулся конкретному письму.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_row_focused(
        &self,
        id: Uuid,
        window: &gpui::Window,
    ) -> bool {
        self.rows
            .iter()
            .any(|row| row.data.id == id && row.focus.is_focused(window))
    }

    /// Читает счётчик из данных, переданных строке папки.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_folder_unread(&self, id: Uuid) -> Option<u64> {
        self.groups
            .iter()
            .flat_map(|group| &group.folders)
            .find(|folder| folder.data.id == id)
            .map(|folder| folder.data.unread_count)
    }

    /// Меняет язык открытой страницы без повторных запросов.
    pub(in crate::gpui_client) fn set_language(
        &mut self,
        language: Language,
        cx: &mut Context<Self>,
    ) {
        if self.language != language {
            self.language = language;
            self.localize_drafts(cx);
            self.localize_mailbox_form(cx);
            let stamp = self
                .reading
                .as_ref()
                .and_then(|reading| reading.stamp.as_ref());
            self.reader.update(cx, |reader, cx| {
                reader.set_language(language, view::reader_time(stamp, language), cx);
            });
            cx.notify();
        }
    }

    /// Запрашивает серверные ящики и папки от имени того же входа.
    fn load_directory(&mut self, cx: &mut Context<Self>) {
        if self.directory_task.is_some() || self.reconciliation.active.is_some() {
            return;
        }
        self.directory = Load::Loading;
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        let operation = self.reconciliation.operation;
        self.directory_task = Some(cx.spawn(async move |page, cx| {
            let result = background::read_directory(&runtime, session, true).await;
            let _ = page.update(cx, |page, cx| {
                page.directory_task = None;
                match result {
                    Ok((mailboxes, folders)) => {
                        page.reconciliation.directory_confirmed();
                        page.show_directory(mailboxes.unwrap_or_default(), folders, cx);
                    }
                    Err(problem) => page.directory = Load::Failed(problem),
                }
                log::debug!("Почта: операция={operation} этап=каталог режим=первичный");
                page.schedule_reconciliation(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Группирует физические папки и открывает первую подходящую входящую.
    fn show_directory(
        &mut self,
        mailboxes: Vec<Mailbox>,
        folders: Vec<Folder>,
        cx: &mut Context<Self>,
    ) {
        // Исчезнувший ящик больше не разрешает читать его старую выбранную папку.
        let vanished_mailbox = self.folder.and_then(|selected| {
            self.groups.iter().find_map(|group| {
                let GroupSource::External(old) = &group.source else {
                    return None;
                };
                (group
                    .folders
                    .iter()
                    .any(|folder| folder.data.id == selected)
                    && !mailboxes.iter().any(|mailbox| mailbox.id == old.id))
                .then_some(old.id)
            })
        });
        let mut folders = folders;
        if let Some(mailbox) = vanished_mailbox {
            folders.retain(|folder| folder.mailbox_id != Some(mailbox));
        }
        let mut previous = std::mem::take(&mut self.groups);
        self.groups = mailboxes
            .into_iter()
            .map(|mailbox| {
                let existing = previous.iter().position(|group| {
                    matches!(&group.source, GroupSource::External(old) if old.id == mailbox.id)
                });
                if let Some(index) = existing {
                    let mut group = previous.remove(index);
                    group.source = GroupSource::External(mailbox);
                    group
                } else {
                    Group::new(GroupSource::External(mailbox), Vec::new(), cx)
                }
            })
            .collect();
        self.groups.push(
            previous
                .iter()
                .position(|group| matches!(group.source, GroupSource::Workspace))
                .map(|index| previous.remove(index))
                .unwrap_or_else(|| Group::new(GroupSource::Workspace, Vec::new(), cx)),
        );
        self.groups.extend(
            previous
                .into_iter()
                .filter(|group| matches!(group.source, GroupSource::Other)),
        );
        self.directory = Load::Ready;
        self.update_folders(folders, cx);
    }

    /// Обновляет серверные папки и счётчики, сохраняя текущий выбор и фокус.
    fn update_folders(&mut self, mut folders: Vec<Folder>, cx: &mut Context<Self>) {
        for group in &mut self.groups {
            let remaining = match &group.source {
                GroupSource::External(mailbox) => folders
                    .extract_if(.., |folder| folder.mailbox_id == Some(mailbox.id))
                    .collect(),
                GroupSource::Workspace => folders
                    .extract_if(.., |folder| folder.mailbox_id.is_none())
                    .collect(),
                GroupSource::Other => std::mem::take(&mut folders),
            };
            group.update(remaining, cx);
        }
        if !folders.is_empty() {
            self.groups
                .push(Group::new(GroupSource::Other, folders, cx));
        }
        self.update_reader_controls(cx);
        let previous_scope = self.starred_scope;
        if previous_scope.is_some_and(|scope| {
            self.groups
                .iter()
                .any(|group| group.starred_scope() == Some(scope))
        }) {
            return;
        }
        let lost_starred = self.starred_scope.take().is_some();
        if !lost_starred
            && self.folder.is_some_and(|id| {
                self.groups
                    .iter()
                    .flat_map(|group| &group.folders)
                    .any(|folder| folder.data.id == id)
            })
        {
            return;
        }
        let available = || self.groups.iter().filter(|group| !group.folders.is_empty());
        let initial = available()
            .find(|group| matches!(&group.source, GroupSource::External(mailbox) if !mailbox.disabled))
            .or_else(|| available().find(|group| matches!(group.source, GroupSource::Workspace)))
            .or_else(|| available().next());
        if let Some(group) = initial {
            let folder = group
                .folders
                .iter()
                .find(|folder| folder.data.kind == FolderKind::Inbox)
                .unwrap_or(&group.folders[0])
                .data
                .id;
            if lost_starred {
                self.folder = None;
            }
            self.select_folder(folder, cx);
        } else if self.folder.take().is_some() || lost_starred {
            self.close_reader(false, cx);
            self.clear_bulk_selection();
            self.list_task = None;
            self.list_revision = self.list_revision.wrapping_add(1);
            self.rows.clear();
            self.row_ids.clear();
            self.next = None;
            self.loaded_pages = 0;
            self.reconciliation.list_confirmed = None;
            self.list = Load::Ready;
        }
    }

    /// Выбирает папку и сбрасывает список предыдущей папки.
    fn select_folder(&mut self, folder: Uuid, cx: &mut Context<Self>) {
        if !self
            .groups
            .iter()
            .flat_map(|group| &group.folders)
            .any(|row| row.data.id == folder)
        {
            return;
        }
        self.leave_drafts();
        cx.notify();
        if self.starred_scope.take().is_some() || self.folder != Some(folder) {
            self.folder = Some(folder);
            self.close_reader(false, cx);
            self.load_list(ListRequest::First, cx);
        }
    }

    /// Открывает подтверждённые сервером звёздочки одного внешнего ящика или Workspace.
    fn select_starred(&mut self, scope: MessageScope, cx: &mut Context<Self>) {
        if !self
            .groups
            .iter()
            .any(|group| group.starred_scope() == Some(scope))
        {
            return;
        }
        self.leave_drafts();
        if self.starred_scope != Some(scope) {
            self.starred_scope = Some(scope);
            self.close_reader(false, cx);
            self.load_list(ListRequest::First, cx);
        }
        cx.notify();
    }

    /// Привязывает фильтр и маркер к одному серверному запросу.
    fn list_query(&self) -> Option<MessageQuery> {
        let scope = self
            .starred_scope
            .or_else(|| self.folder.map(MessageScope::Folder))?;
        Some(MessageQuery {
            scope,
            read: self.unread_only.then_some(false),
            starred: self.starred_scope.map(|_| true),
        })
    }

    /// Действительно меняет серверный фильтр только при новом значении.
    fn filter(&mut self, unread_only: bool, cx: &mut Context<Self>) {
        if self.unread_only != unread_only {
            self.unread_only = unread_only;
            self.load_list(ListRequest::First, cx);
        }
    }

    /// Запрашивает первую страницу или следующий курсор текущей папки.
    fn load_list(&mut self, mode: ListRequest, cx: &mut Context<Self>) {
        let Some(query) = self.list_query() else {
            return;
        };
        let marker = if mode == ListRequest::More {
            if self.list_task.is_some()
                || self.reconciliation.active.is_some()
                || self.next.is_none()
            {
                return;
            }
            self.next.clone()
        } else {
            if mode == ListRequest::First {
                self.clear_bulk_selection();
                self.rows.clear();
                self.row_ids.clear();
                self.next = None;
                self.loaded_pages = 0;
                self.reconciliation.list_confirmed = None;
                self.list_scroll.set_offset(point(px(0.), px(0.)));
                self.restore_focus = None;
            }
            None
        };
        // При повторной сверке подтверждённый пустой список остаётся видимым.
        self.list = if mode == ListRequest::Refresh && self.loaded_pages > 0 {
            Load::Ready
        } else {
            Load::Loading
        };
        let operation = self.reconciliation.operation;
        self.list_revision = self.list_revision.wrapping_add(1);
        let revision = self.list_revision;
        let page_count = if mode == ListRequest::Refresh {
            self.loaded_pages.max(1)
        } else {
            1
        };
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        self.list_task = Some(cx.spawn(async move |page, cx| {
            let reply = runtime
                .request(move |services| async move {
                    let mut snapshot = ListSnapshot {
                        messages: Vec::new(),
                        next: marker,
                        pages: 0,
                    };
                    for _ in 0..page_count {
                        let page = services
                            .mail
                            .list_messages(
                                &owner,
                                generation,
                                query,
                                PAGE_SIZE,
                                snapshot.next.as_ref(),
                            )
                            .await?;
                        snapshot.messages.extend(page.messages);
                        snapshot.next = page.next;
                        snapshot.pages += 1;
                        if snapshot.next.is_none() {
                            break;
                        }
                    }
                    Ok(snapshot)
                })
                .await;
            let _ = page.update(cx, |page, cx| {
                if page.list_revision != revision {
                    return;
                }
                page.list_task = None;
                match Problem::result(reply) {
                    Ok(messages) => {
                        log::debug!(
                            "Почта: операция={operation} этап=список строки={} страницы={}",
                            messages.messages.len(),
                            messages.pages
                        );
                        if mode != ListRequest::More {
                            page.reconciliation.list_confirmed = Some(std::time::Instant::now());
                        }
                        page.apply_list(messages, mode, cx);
                    }
                    Err(Problem::Missing) if mode == ListRequest::More => {
                        page.list = Load::Failed(Problem::Refresh);
                        page.list_retry = ListRequest::Refresh;
                    }
                    Err(problem) => {
                        if problem.invalidates_data() {
                            page.invalidate_list(cx);
                            if problem == Problem::Session {
                                page.invalidate_directory(problem, cx);
                            }
                        }
                        page.list = Load::Failed(problem);
                        page.list_retry = mode;
                    }
                }
                page.finish_list_reconciliation(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Применяет полный результат или добавляет следующую страницу в порядке сервера.
    fn apply_list(&mut self, messages: ListSnapshot, mode: ListRequest, cx: &mut Context<Self>) {
        for summary in &messages.messages {
            self.clear_confirmed_failure(summary);
            self.reconcile_delete_location(summary);
        }
        self.next = messages.next;
        let mut focus = HashMap::new();
        if mode != ListRequest::More {
            focus.extend(self.rows.drain(..).map(|row| (row.data.id, row.focus)));
            self.row_ids.clear();
            self.loaded_pages = 0;
        }
        self.loaded_pages = self.loaded_pages.saturating_add(messages.pages);
        self.rows
            .extend(messages.messages.into_iter().filter_map(|data| {
                self.row_ids.insert(data.id).then(|| Row {
                    focus: focus
                        .remove(&data.id)
                        .unwrap_or_else(|| cx.focus_handle().tab_stop(true)),
                    data,
                })
            }));
        self.retain_visible_bulk_selection();
        self.list = Load::Ready;
    }

    /// Открывает выбранную карточку, сохраняя список и его прокрутку.
    fn open(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if !self.row_ids.contains(&id) {
            return;
        }
        self.fetch_card(id, true, cx);
    }

    /// Загружает карточку, отличая новое открытие от сверки после команды.
    fn fetch_card(&mut self, id: Uuid, auto_read: bool, cx: &mut Context<Self>) {
        self.cancel_delete_confirmation();
        if self.reading.is_none() {
            self.saved_offset = self.list_scroll.offset();
        }
        self.reader_revision = self.reader_revision.wrapping_add(1);
        self.focus_reader = true;
        let revision = self.reader_revision;
        self.reading = Some(Reading {
            id,
            load: Load::Loading,
            stamp: None,
            summary: None,
        });
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        self.reader_task = Some(cx.spawn(async move |page, cx| {
            let reply = runtime
                .request(move |services| async move {
                    services.mail.get_message(&owner, generation, id).await
                })
                .await;
            let _ = page.update(cx, |page, cx| {
                if page.reader_revision != revision {
                    return;
                }
                page.reader_task = None;
                match Problem::result(reply) {
                    Ok(message) => page.show_message(message, auto_read, cx),
                    Err(problem) => {
                        page.reading = Some(Reading {
                            id,
                            load: Load::Failed(problem),
                            stamp: None,
                            summary: None,
                        })
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Передаёт подтверждённую карточку в общий компонент чтения.
    fn show_message(&mut self, message: MessageDetails, auto_read: bool, cx: &mut Context<Self>) {
        let id = message.summary.id;
        let stamp = view::display_time(&message.summary);
        let summary = message.summary.clone();
        let attachments = summary.attachment_urns.clone();
        let unread = !summary.read;
        self.clear_confirmed_failure(&summary);
        self.reconcile_delete_location(&summary);
        self.reader.update(cx, |reader, cx| {
            reader.show_loaded(
                view::reader_message(message, view::reader_time(stamp.as_ref(), self.language)),
                cx,
            );
        });
        self.reading = Some(Reading {
            id,
            load: Load::Ready,
            stamp,
            summary: Some(summary),
        });
        self.sync_reader_attachments(id, &attachments, cx);
        self.update_reader_controls(cx);
        if auto_read && unread && !self.message_write_blocked(id) {
            self.change_open_message(MessageAction::Read(true), cx);
        }
    }

    /// Возвращает список и отменяет ожидаемую карточку.
    fn close_reader(&mut self, restore: bool, cx: &mut Context<Self>) {
        self.cancel_delete_confirmation();
        self.reader_revision = self.reader_revision.wrapping_add(1);
        self.reader_task = None;
        self.focus_reader = false;
        if let Some(reading) = self.reading.take() {
            self.clear_reader_attachments(cx);
            self.reader.update(cx, |reader, cx| reader.clear(cx));
            if restore {
                self.list_scroll.set_offset(self.saved_offset);
                self.restore_focus = Some(reading.id);
            }
            cx.notify();
        }
    }
}

impl Group {
    /// Создаёт раскрытую группу с доступными папками.
    fn new(source: GroupSource, folders: Vec<Folder>, cx: &mut Context<LiveMail>) -> Self {
        Self {
            source,
            folders: folders
                .into_iter()
                .map(|data| FolderRow {
                    data,
                    focus: cx.focus_handle().tab_stop(true),
                    move_focus: cx.focus_handle().tab_stop(true),
                })
                .collect(),
            expanded: true,
            focus: cx.focus_handle().tab_stop(true),
            add_focus: cx.focus_handle().tab_stop(true),
            starred_focus: cx.focus_handle().tab_stop(true),
        }
    }

    /// Возвращает область избранного для подтверждённого ящика.
    fn starred_scope(&self) -> Option<MessageScope> {
        match &self.source {
            GroupSource::External(mailbox) => Some(MessageScope::Mailbox(mailbox.id)),
            GroupSource::Workspace if !self.folders.is_empty() => Some(MessageScope::WorkspaceOnly),
            _ => None,
        }
    }

    /// Сохраняет фокус папок, которые уже были в этой группе.
    fn update(&mut self, folders: Vec<Folder>, cx: &mut Context<LiveMail>) {
        let mut focus: HashMap<_, _> = self
            .folders
            .drain(..)
            .map(|folder| (folder.data.id, (folder.focus, folder.move_focus)))
            .collect();
        self.folders = folders
            .into_iter()
            .map(|data| {
                let (focus, move_focus) = focus.remove(&data.id).unwrap_or_else(|| {
                    (
                        cx.focus_handle().tab_stop(true),
                        cx.focus_handle().tab_stop(true),
                    )
                });
                FolderRow {
                    data,
                    focus,
                    move_focus,
                }
            })
            .collect();
    }
}

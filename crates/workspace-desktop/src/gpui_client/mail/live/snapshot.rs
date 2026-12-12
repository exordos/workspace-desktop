//! Сохраняет подтверждённый каталог, выбранную область и ограниченный список одного входа.

use std::{
    mem::size_of,
    time::{Duration, Instant},
};

use super::{background::Refresh, *};

const FRESH_FOR: Duration = Duration::from_secs(30);
const MAX_PAGES: u32 = 3;
const MAX_BYTES: usize = 1024 * 1024;

/// Подтверждённое чтение, которое окно может применить при следующем открытии Почты.
pub(in crate::gpui_client) struct MailPageSnapshot {
    session: AccountSession, // Полный владелец, проект и поколение входа.
    mailboxes: Vec<Mailbox>, // Вернувшиеся с сервера внешние ящики.
    folders: Vec<Folder>,    // Папки и последние подтверждённые счётчики.
    folder: Option<Uuid>,    // Выбранная физическая папка, в том числе под областью избранного.
    starred_scope: Option<MessageScope>, // Выбранная область избранного, если открыта.
    unread_only: bool,       // Показывались только непрочитанные.
    list: Option<ConfirmedList>, // Выдача с курсором или только каталог.
    directory_confirmed: Instant, // Когда последний раз подтверждён полный каталог.
    dirty: Refresh,          // Какие чтения нужно повторить на новом экране.
}

/// Выдача одного запроса. Пустой вектор тоже означает полученный результат.
struct ConfirmedList {
    query: MessageQuery, // Область и фильтры, которым привязан курсор.
    data: ListSnapshot,  // Строки, курсор и число страниц из согласованного результата.
    confirmed: Instant,  // Когда подтвердился префикс текущего запроса.
}

impl MailPageSnapshot {
    /// Возвращает полный вход, которому принадлежит снимок.
    pub(in crate::gpui_client) fn session(&self) -> &AccountSession {
        &self.session
    }

    /// Объединяет полученные в другом разделе сигналы для ближайшего открытия.
    pub(in crate::gpui_client) fn mark_dirty(&mut self, directory: bool, list: bool) {
        self.dirty.merge(Refresh::page(directory, list));
    }
}

impl LiveMail {
    /// Копирует подтверждённые данные в пределах бюджета памяти окна.
    pub(in crate::gpui_client) fn snapshot(&self) -> Option<MailPageSnapshot> {
        let directory_confirmed = self.reconciliation.full_confirmed?;
        let query = self.list_query();
        if !matches!(self.directory, Load::Ready) || (query.is_some() && self.loaded_pages == 0) {
            return None;
        }
        let mailboxes = self.groups.iter().filter_map(|group| match &group.source {
            GroupSource::External(mailbox) => Some(mailbox),
            _ => None,
        });
        let folders = self
            .groups
            .iter()
            .flat_map(|group| group.folders.iter().map(|row| &row.data));
        let directory_bytes = size_of::<MailPageSnapshot>()
            + owner_bytes(&self.session)
            + mailboxes.clone().map(mailbox_bytes).sum::<usize>()
            + folders
                .clone()
                .map(|folder| size_of::<Folder>() + folder.name.len())
                .sum::<usize>();
        if directory_bytes > MAX_BYTES {
            return None;
        }
        let list = query
            .zip(self.reconciliation.list_confirmed)
            .and_then(|(query, confirmed)| {
                if self.loaded_pages > MAX_PAGES
                    || self.rows.len() > (MAX_PAGES * PAGE_SIZE.get()) as usize
                {
                    return None;
                }
                // Курсор владеет собственной копией строк владельца.
                let marker_bytes = self.next.as_ref().map_or(0, |_| owner_bytes(&self.session));
                let list_bytes = marker_bytes
                    + self
                        .rows
                        .iter()
                        .map(|row| summary_bytes(&row.data))
                        .sum::<usize>();
                (directory_bytes + list_bytes <= MAX_BYTES).then(|| ConfirmedList {
                    query,
                    data: ListSnapshot {
                        messages: self.rows.iter().map(|row| row.data.clone()).collect(),
                        next: self.next.clone(),
                        pages: self.loaded_pages,
                    },
                    confirmed,
                })
            });
        let mut dirty = self.reconciliation.pending;
        dirty.merge(self.reconciliation.active.unwrap_or_default());
        dirty.merge(self.reconciliation.retry);
        dirty.merge(self.reconciliation.local_dirty);
        dirty.list |= matches!(self.list, Load::Failed(_));
        Some(MailPageSnapshot {
            session: self.session.clone(),
            mailboxes: mailboxes
                .map(|mailbox| Mailbox {
                    id: mailbox.id,
                    provider: mailbox.provider.clone(),
                    address: mailbox.address.clone(),
                    status: mailbox.status,
                    disabled: mailbox.disabled,
                    error_description: None,
                })
                .collect(),
            folders: folders.cloned().collect(),
            folder: self.folder,
            starred_scope: self.starred_scope,
            unread_only: self.unread_only,
            list,
            directory_confirmed,
            dirty,
        })
    }

    /// Применяет подтверждённые данные до чтения и ставит нужную сверку в очередь.
    pub(super) fn restore_snapshot(
        &mut self,
        snapshot: Option<MailPageSnapshot>,
        cx: &mut Context<Self>,
    ) -> bool {
        let operation = self.reconciliation.operation;
        let Some(snapshot) = snapshot.filter(|snapshot| snapshot.session == self.session) else {
            log::debug!("Почта: операция={operation} снимок=недоступен");
            return false;
        };
        self.folder = snapshot.folder;
        self.starred_scope = snapshot.starred_scope;
        self.unread_only = snapshot.unread_only;
        self.show_directory(snapshot.mailboxes, snapshot.folders, cx);
        self.reconciliation.full_confirmed = Some(snapshot.directory_confirmed);
        let mut refresh = snapshot.dirty;
        if snapshot.directory_confirmed.elapsed() >= FRESH_FOR {
            refresh.merge(Refresh::page(true, true));
        }
        if let Some(list) = snapshot
            .list
            .filter(|list| Some(list.query) == self.list_query())
        {
            self.reconciliation.list_confirmed = Some(list.confirmed);
            if list.confirmed.elapsed() >= FRESH_FOR {
                refresh.merge(Refresh::page(false, true));
            }
            self.apply_list(list.data, ListRequest::First, cx);
        } else if self.list_query().is_some() && self.list_task.is_none() && !refresh.folders {
            self.load_list(ListRequest::First, cx);
        } else if self.list_query().is_some() && self.list_task.is_none() {
            refresh.list = true;
        }
        if refresh.list {
            refresh.folders = true;
        }
        log::debug!(
            "Почта: операция={operation} снимок=применён строки={} страницы={} сверка_ящиков={} сверка_папок={} сверка_списка={}",
            self.rows.len(),
            self.loaded_pages,
            refresh.full,
            refresh.folders,
            refresh.list
        );
        self.queue_reconciliation(refresh, cx);
        true
    }
}

/// Считает выделенные строки владельца, используемые также внутри курсора.
fn owner_bytes(session: &AccountSession) -> usize {
    let owner = &session.owner;
    owner.account_id.0.len()
        + owner.server.len()
        + owner.organization_id.len()
        + owner.project_id.len()
        + owner.user_id.len()
}

/// Считает запись ящика и принадлежащие ей строки.
fn mailbox_bytes(mailbox: &Mailbox) -> usize {
    size_of::<Mailbox>() + mailbox.provider.len() + mailbox.address.as_ref().map_or(0, String::len)
}

/// Оценивает запись письма вместе со строками и массивами, которые будут скопированы.
fn summary_bytes(summary: &MessageSummary) -> usize {
    size_of::<MessageSummary>()
        + summary.from_address.len()
        + summary.subject.len()
        + summary.created_at.len()
        + summary.sent_at.as_ref().map_or(0, String::len)
        + summary.preview.len()
        + summary
            .to_addresses
            .iter()
            .chain(&summary.attachment_urns)
            .map(|value| size_of::<String>() + value.len())
            .sum::<usize>()
}

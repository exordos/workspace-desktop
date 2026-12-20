//! Обновляет почтовую сводку каждого действующего входа и видимый экран после событий.
//! Помечает скрытый снимок отдельно от сводки и отбрасывает ответы прежних входов.

use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

use gpui::{Context, Task};
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;
use workspace_core::{
    auth::{AuthError, IamError, SessionStatus},
    mail::{InboxSummary, MailError, MailResource},
    sync::SyncChange,
};

use crate::gpui_client::{
    contracts::{AccountSession, AccountSnapshot, RuntimeEvent},
    runtime::{RequestError, RuntimeClient},
};

use super::Client;

const COALESCE: Duration = Duration::from_millis(90);
const RETRIES: [Duration; 3] = [
    Duration::from_millis(350),
    Duration::from_secs(1),
    Duration::from_secs(3),
];

/// Почтовые данные окна, принадлежащие всем его действующим входам.
pub(super) struct MailBackground {
    accounts: HashMap<AccountSession, AccountMail>, // Сводки и очереди по поколениям входа.
    _local_events: Task<()>, // Локальные подтверждения записей из рабочего потока.
}

/// Один снимок и работа, которая восстанавливает его после изменения.
#[derive(Default)]
struct AccountMail {
    count: Option<u64>,     // Последнее подтверждённое число в папках «Входящие».
    access_denied: bool,    // Последний известный отказ в доступе запрещает сохранять страницу.
    task: Option<Task<()>>, // Пауза перед запросом или сам запрос.
    operation: Uuid,        // Отличает ответ предыдущей работы в том же входе.
    running: bool,          // Запрос уже ушёл, следующее изменение требует новой сверки.
    again: bool,            // Пришли события после начала этой сверки.
    failures: usize,        // Число временных сбоев с последнего сигнала.
}

/// Объединяет изменения, влияющие на один открытый экран.
#[derive(Default)]
struct PageRefresh {
    directory: bool,         // Обновились сведения о ящиках или полный снимок.
    list: bool,              // Папки, счётчики и выбранный список требуют сверки.
    drafts: bool,            // Список черновиков менялся.
    recheck_open: bool,      // Нужно сверить любое открытое письмо после разрыва.
    messages: HashSet<Uuid>, // UUID писем, карточки которых могли измениться.
}

impl PageRefresh {
    /// Запрашивает новый снимок всех видимых данных после потери части журнала.
    fn reset() -> Self {
        Self {
            directory: true,
            list: true,
            drafts: true,
            recheck_open: true,
            messages: HashSet::new(),
        }
    }
}

impl MailBackground {
    /// Возвращает подтверждённое число входящих для точного поколения входа.
    pub(super) fn unread_count(&self, session: &AccountSession) -> Option<u64> {
        self.accounts.get(session)?.count
    }

    /// Подписывает окно на результаты почтовых команд независимо от текущего раздела.
    pub(super) fn new(runtime: &RuntimeClient, cx: &mut Context<Client>) -> Self {
        let mut changes = runtime.mail_changes();
        let local_events = cx.spawn(async move |client, cx| {
            loop {
                let change = match changes.recv().await {
                    Ok(change) => Some(change),
                    Err(RecvError::Lagged(_)) => None,
                    Err(RecvError::Closed) => break,
                };
                if client
                    .update(cx, |client, cx| {
                        if let Some(change) = change {
                            let session = &change.session;
                            if !client.mail_background.accounts.contains_key(session) {
                                return;
                            }
                            if let Some(page) = &client.mail {
                                page.update(cx, |page, cx| page.apply_local_change(&change, cx));
                            }
                            client.mark_hidden_mail_dirty(session, change.mailboxes, true);
                            client.invalidate_mail_summary(session, false, cx);
                        } else {
                            client.reset_mail_summaries(false, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Self {
            accounts: HashMap::new(),
            _local_events: local_events,
        }
    }
}

impl Client {
    /// Читает подтверждённую сводку для проверки невыбранного входа.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_mail_summary(&self, session: &AccountSession) -> Option<(u64, bool)> {
        let account = self.mail_background.accounts.get(session)?;
        Some((account.count?, account.task.is_none()))
    }

    /// Принимает только события известных действующих входов.
    pub(super) fn sync_mail_background_event(
        &mut self,
        event: &RuntimeEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            RuntimeEvent::Accounts(accounts) => self.sync_mail_background_accounts(accounts, cx),
            RuntimeEvent::Sync(update) => {
                let session = AccountSession {
                    owner: update.context.clone(),
                    generation: update.generation,
                };
                if !self.mail_background.accounts.contains_key(&session) {
                    return;
                }
                let mut refresh = PageRefresh::default();
                let mut reset_summary = false;
                match &update.change {
                    SyncChange::MailChanged(change) => match change.resource {
                        MailResource::Mailbox => refresh = PageRefresh::reset(),
                        MailResource::Folder => {
                            refresh.list = true;
                            refresh.drafts = true;
                        }
                        MailResource::Message => {
                            refresh.list = true;
                            refresh.messages.insert(change.id);
                        }
                        MailResource::Draft => refresh.drafts = true,
                    },
                    SyncChange::MessengerSourceReady => refresh = PageRefresh::reset(),
                    SyncChange::MessengerReset => {
                        refresh = PageRefresh::reset();
                        reset_summary = true;
                    }
                    _ => return,
                }
                self.refresh_mail_page(&session, refresh, cx);
                self.invalidate_mail_summary(&session, reset_summary, cx);
            }
            RuntimeEvent::SyncLagged => self.reset_mail_summaries(true, cx),
            _ => {}
        }
    }

    /// Передаёт изменение экрану или помечает данные для следующего открытия.
    fn refresh_mail_page(
        &mut self,
        session: &AccountSession,
        refresh: PageRefresh,
        cx: &mut Context<Self>,
    ) {
        self.mark_hidden_mail_dirty(session, refresh.directory, refresh.list);
        if let Some(page) = self
            .mail
            .as_ref()
            .filter(|page| page.read(cx).session() == session)
        {
            page.update(cx, |page, cx| {
                page.refresh_from_server(
                    refresh.directory,
                    refresh.list,
                    refresh.drafts,
                    refresh.recheck_open,
                    &refresh.messages,
                    cx,
                );
            });
        }
    }

    /// Хранит только признаки сверки скрытой страницы, без очереди событий.
    fn mark_hidden_mail_dirty(&mut self, session: &AccountSession, directory: bool, list: bool) {
        if let Some(snapshot) = self
            .mail_snapshot
            .as_mut()
            .filter(|snapshot| snapshot.session() == session)
        {
            snapshot.mark_dirty(directory, list);
        }
    }

    /// Разрешает сохранить снимок, пока для входа нет подтверждённого отказа.
    pub(super) fn mail_snapshot_allowed(&self, session: &AccountSession) -> bool {
        self.mail_background
            .accounts
            .get(session)
            .is_some_and(|account| !account.access_denied)
    }

    /// Передаёт в верхнюю панель счётчик выбранного, а не последнего ответившего входа.
    pub(super) fn render_mail_summary(&self, cx: &mut Context<Self>) {
        let count = self
            .shell
            .selected()
            .and_then(|session| self.mail_background.unread_count(session));
        self.top_bar
            .update(cx, |view, cx| view.set_mail_unread(count, cx));
    }

    /// Удаляет задачи недействующих входов и запрашивает первый снимок новых.
    fn sync_mail_background_accounts(
        &mut self,
        accounts: &[AccountSnapshot],
        cx: &mut Context<Self>,
    ) {
        let active = accounts
            .iter()
            .filter(|account| account.status == SessionStatus::Active)
            .map(|account| account.session.clone())
            .collect::<HashSet<_>>();
        self.mail_background
            .accounts
            .retain(|session, _| active.contains(session));
        for session in active {
            if let std::collections::hash_map::Entry::Vacant(entry) =
                self.mail_background.accounts.entry(session.clone())
            {
                entry.insert(AccountMail::default());
                self.schedule_mail_summary(&session, COALESCE, cx);
            }
        }
    }

    /// Перечитывает данные всех входов после потери части событий.
    fn reset_mail_summaries(&mut self, reset_count: bool, cx: &mut Context<Self>) {
        let sessions = self
            .mail_background
            .accounts
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        for session in sessions {
            self.refresh_mail_page(&session, PageRefresh::reset(), cx);
            self.invalidate_mail_summary(&session, reset_count, cx);
        }
    }

    /// Объединяет новые сигналы с запланированной работой или отмечает ещё одну сверку.
    fn invalidate_mail_summary(
        &mut self,
        session: &AccountSession,
        reset: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(account) = self.mail_background.accounts.get_mut(session) else {
            return;
        };
        if reset {
            account.count = None;
        }
        account.failures = 0;
        account.again |= account.running;
        if account.task.is_none() {
            self.schedule_mail_summary(session, COALESCE, cx);
        }
        if reset {
            self.render_mail_summary(cx);
        }
    }

    /// Запускает единственную задачу на вход после паузы для близких изменений.
    fn schedule_mail_summary(
        &mut self,
        session: &AccountSession,
        delay: Duration,
        cx: &mut Context<Self>,
    ) {
        let Some(account) = self.mail_background.accounts.get_mut(session) else {
            return;
        };
        let operation = Uuid::new_v4();
        account.operation = operation;
        let runtime = self.runtime.clone();
        let session = session.clone();
        account.task = Some(cx.spawn(async move |client, cx| {
            cx.background_executor().timer(delay).await;
            let current = client
                .update(cx, |client, _| {
                    client.start_mail_summary(&session, operation)
                })
                .unwrap_or(false);
            if !current {
                return;
            }
            let owner = session.clone();
            let result = runtime
                .request(move |services| async move {
                    services
                        .mail
                        .inbox_summary(&owner.owner, owner.generation)
                        .await
                })
                .await;
            let _ = client.update(cx, |client, cx| {
                client.finish_mail_summary(&session, operation, result, cx)
            });
        }));
    }

    /// Отмечает начало сетевого чтения сводки для действующего входа.
    fn start_mail_summary(&mut self, session: &AccountSession, operation: Uuid) -> bool {
        let Some(account) = self
            .mail_background
            .accounts
            .get_mut(session)
            .filter(|account| account.operation == operation)
        else {
            return false;
        };
        account.running = true;
        true
    }

    /// Публикует только действующий снимок и ограничивает повторы временной ошибки.
    fn finish_mail_summary(
        &mut self,
        session: &AccountSession,
        operation: Uuid,
        result: Result<Result<InboxSummary, MailError>, RequestError>,
        cx: &mut Context<Self>,
    ) {
        let Some(account) = self
            .mail_background
            .accounts
            .get_mut(session)
            .filter(|account| account.operation == operation)
        else {
            return;
        };
        account.task = None;
        account.running = false;
        // Даже при ожидающем повторе отказ уже запрещает показывать данные этого входа.
        let denied = matches!(
            &result,
            Ok(Err(MailError::Unauthorized
                | MailError::Forbidden
                | MailError::Auth(
                    AuthError::SessionUnavailable
                        | AuthError::ReauthenticationRequired
                        | AuthError::LogoutPending
                        | AuthError::Iam(IamError::ReauthenticationRequired)
                )))
        );
        if denied {
            account.access_denied = true;
            account.count = None;
            if self
                .mail_snapshot
                .as_ref()
                .is_some_and(|snapshot| snapshot.session() == session)
            {
                self.mail_snapshot = None;
            }
            if let Some(page) = self
                .mail
                .as_ref()
                .filter(|page| page.read(cx).session() == session)
            {
                page.update(cx, |page, cx| page.revoke_page_access(cx));
            }
        }
        if std::mem::take(&mut account.again) {
            if denied {
                self.render_mail_summary(cx);
                self.sync_system_badge(cx);
            }
            self.schedule_mail_summary(session, COALESCE, cx);
            return;
        }
        match result {
            Ok(Ok(summary)) => {
                account.count = Some(summary.unread_count);
                account.access_denied = false;
                account.failures = 0;
                self.render_mail_summary(cx);
                self.sync_system_badge(cx);
            }
            Err(RequestError::Busy)
            | Ok(Err(
                MailError::Temporary | MailError::Auth(AuthError::Iam(IamError::Temporary)),
            )) => {
                if let Some(delay) = RETRIES.get(account.failures).copied() {
                    account.failures += 1;
                    self.schedule_mail_summary(session, delay, cx);
                }
            }
            _ => {
                account.count = None;
                self.render_mail_summary(cx);
                self.sync_system_badge(cx);
            }
        }
    }
}

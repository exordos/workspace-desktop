//! Связывает список серверных черновиков, редактор и состояния отправки.

mod view;
mod worker;

use gpui::{Subscription, Window};
use tokio::sync::mpsc::{self, UnboundedSender};
use workspace_core::mail::{
    DeliveryStatus, DraftFields, DraftPageMarker, MailDraft, ReplyMode, reply_fields,
};

use super::{
    super::{
        compose::{ComposeEvent, ComposeMode, ComposeState, MailCompose},
        reader::{ComposeKind, ComposeRequest},
    },
    *,
};
use worker::{DraftWriter, Intent, Job, Reply};

/// Неизменяемая связь черновика с отправителем и физической папкой.
#[derive(Clone)]
struct DraftBinding {
    id: Uuid,              // Серверный или заранее выбранный UUID черновика.
    folder: Uuid,          // Физическая папка для ресурса Workspace.
    mailbox: Option<Uuid>, // Ящик или собственная область Workspace.
    sender: String,        // Подтверждённый адрес отправителя.
    can_send: bool,        // Разрешена отправка по SMTP.
}

/// Этап работы одного открытого редактора.
#[derive(Clone, Copy)]
enum Phase {
    Editing,              // Рабочее поле доступно для ввода, включая автосохранение.
    Writing,              // Идёт явное закрытие, удаление, отправка или сверка.
    Sent(DeliveryStatus), // Сервер уже принял письмо или сообщил итог SMTP.
    Unverified,           // Ожидает чтения итога прежней отправки.
    Conflict,             // Серверный черновик изменился, нужно перечитать его.
}

/// Отслеживает очередную версию ввода и состояние открытого черновика.
struct EditingDraft {
    binding: DraftBinding,        // Точное назначение и серверный UUID.
    incarnation: Uuid,            // Отличает повторное открытие того же черновика.
    jobs: UnboundedSender<Job>,   // Последовательно обрабатывает изменения.
    latest: DraftFields,          // Поля последнего отправленного намерения.
    revision: u64,                // Идентификатор последнего намерения.
    stored: bool,                 // На сервере подтверждено существование черновика.
    stored_once: bool,            // Редактор уже передавал поля рабочему потоку.
    phase: Phase,                 // Текущий этап работы.
    status: Option<&'static str>, // Подпись результата или ожидания.
}

/// Показывает черновики выбранного ящика отдельно от физических почтовых папок.
struct DraftList {
    scope: MessageScope,           // Тот же ящик для всех страниц текущей выдачи.
    rows: Vec<MailDraft>,          // Редактируемые серверные черновики.
    next: Option<DraftPageMarker>, // Переход к следующей странице Workspace API.
    load: Load,                    // Состояние чтения.
    more: bool,                    // Ошибка или загрузка относится к продолжению.
}

/// Редактор и независимый экран серверных черновиков текущего входа.
pub(super) struct Drafts {
    editor: Entity<MailCompose>, // Переиспользуемый редактор для нового письма и ответа.
    active: Option<EditingDraft>, // Закрытый редактор не принимает сетевые результаты.
    list: Option<DraftList>,     // Серверная коллекция, когда она выбрана.
    list_task: Option<Task<()>>, // Отменяемый запрос выдачи.
    list_revision: u64,          // Отличает повторы и выход из раздела черновиков.
    open_task: Option<Task<()>>, // Чтение черновика или исходного письма ответа.
    problem: Option<&'static str>, // Объясняет, почему не удалось открыть редактор.
    confirm_delete: bool,        // Перед удалением явным образом запрашивает подтверждение.
    previous_focus: Option<FocusHandle>, // Возвращает фокус после закрытия модального вида.
    modal: bool,                 // Модальный слой был показан в предыдущем кадре.
    _events: Subscription,       // Слушает типизированные намерения диалога.
}

impl Drafts {
    /// Подключает один скрытый серверный редактор и его события.
    pub(super) fn new(language: Language, cx: &mut Context<LiveMail>) -> Self {
        let editor = cx.new(|cx| MailCompose::closed(language, cx));
        let events = cx.subscribe(&editor, |page, _, event, cx| page.compose_event(event, cx));
        Self {
            editor,
            active: None,
            list: None,
            list_task: None,
            list_revision: 0,
            open_task: None,
            problem: None,
            confirm_delete: false,
            previous_focus: None,
            modal: false,
            _events: events,
        }
    }
}

impl LiveMail {
    /// Возвращает редактор для операций с текущими вложениями.
    pub(super) fn editor(&self) -> &Entity<MailCompose> {
        &self.drafts.editor
    }

    /// Возвращает свёрнутость, доступность ввода и подпись текущего редактора для UI-тестов.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn compose_state_for_test(
        &self,
        app: &gpui::App,
    ) -> Option<(bool, bool, Option<&'static str>)> {
        self.drafts.active.as_ref().map(|active| {
            (
                self.drafts.editor.read(app).is_minimized(),
                matches!(active.phase, Phase::Editing),
                active.status,
            )
        })
    }

    /// Отличает повторное открытие того же UUID.
    pub(super) fn active_draft_incarnation(&self) -> Option<Uuid> {
        self.drafts.active.as_ref().map(|active| active.incarnation)
    }

    /// Проверяет, что позднее вложение ещё относится к доступному редактору.
    pub(super) fn active_draft_is_editable(&self, incarnation: Uuid) -> bool {
        self.drafts.active.as_ref().is_some_and(|active| {
            active.incarnation == incarnation && matches!(active.phase, Phase::Editing)
        })
    }

    /// Обновляет язык работающего редактора вместе со страницей.
    pub(super) fn localize_drafts(&self, cx: &mut Context<Self>) {
        self.drafts
            .editor
            .update(cx, |editor, cx| editor.set_live_language(self.language, cx));
    }

    /// Возвращает ящик текущей папки или избранного.
    pub(super) fn selected_mailbox(&self) -> Option<Uuid> {
        if let Some(scope) = self.starred_scope {
            return match scope {
                MessageScope::Mailbox(id) => Some(id),
                _ => None,
            };
        }
        self.groups
            .iter()
            .flat_map(|group| &group.folders)
            .find(|folder| Some(folder.data.id) == self.folder)
            .and_then(|folder| folder.data.mailbox_id)
    }

    /// Выбирает папку черновиков нужного ящика и сохраняет его доступность для SMTP.
    fn new_binding(&self, mailbox: Option<Uuid>, exact: bool) -> Option<DraftBinding> {
        let mut candidates = self.groups.iter().filter_map(|group| {
            let GroupSource::External(account) = &group.source else {
                return None;
            };
            let folder = group
                .folders
                .iter()
                .find(|folder| folder.data.kind == FolderKind::Drafts)?;
            Some((account, folder))
        });
        let target = candidates
            .clone()
            .find(|(account, _)| Some(account.id) == mailbox)
            .or_else(|| {
                (!exact)
                    .then(|| candidates.find(|(account, _)| account.can_send()))
                    .flatten()
            });
        if let Some((account, folder)) = target {
            return Some(DraftBinding {
                id: Uuid::new_v4(),
                folder: folder.data.id,
                mailbox: Some(account.id),
                sender: account.address.clone().unwrap_or_default(),
                can_send: account.can_send(),
            });
        }
        if exact && mailbox.is_some() {
            return None;
        }
        let folder = self
            .groups
            .iter()
            .flat_map(|group| &group.folders)
            .find(|folder| {
                folder.data.mailbox_id.is_none() && folder.data.kind == FolderKind::Drafts
            })?;
        Some(DraftBinding {
            id: Uuid::new_v4(),
            folder: folder.data.id,
            mailbox: None,
            sender: String::new(),
            can_send: false,
        })
    }

    /// Открывает новое письмо или разворачивает текущий черновик.
    pub(super) fn new_draft(&mut self, cx: &mut Context<Self>) {
        if self.mailbox_form_is_open() {
            return;
        }
        if self.restore_draft(cx) {
            return;
        }
        self.drafts.open_task = None;
        self.drafts.problem = None;
        self.choose_compose_mailbox(cx);
    }

    /// Открывает редактор для конкретного адреса и подтверждённой папки черновиков.
    pub(super) fn open_mailbox_draft(
        &mut self,
        id: Uuid,
        prepared: Option<&Folder>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.drafts.active.is_some() {
            return true;
        }
        let Some(mailbox) = self
            .connected_mailbox(id)
            .filter(|mailbox| mailbox.can_send())
        else {
            return false;
        };
        let binding = if let Some(folder) = prepared
            .filter(|folder| folder.mailbox_id == Some(id) && folder.kind == FolderKind::Drafts)
        {
            DraftBinding {
                id: Uuid::new_v4(),
                folder: folder.id,
                mailbox: Some(id),
                sender: mailbox.address.clone().unwrap_or_default(),
                can_send: true,
            }
        } else if let Some(binding) = self.new_binding(Some(id), true) {
            binding
        } else {
            return false;
        };
        self.show_editor(binding, DraftFields::default(), ComposeMode::New, false, cx);
        true
    }

    /// Обновляет возможность отправки, сохраняя адрес, содержимое и фокус редактора.
    pub(super) fn update_mailbox_sender(&mut self, cx: &mut Context<Self>) {
        let Some(active) = &self.drafts.active else {
            return;
        };
        let can_send = active
            .binding
            .mailbox
            .and_then(|id| self.connected_mailbox(id))
            .is_some_and(|mailbox| {
                mailbox.can_send()
                    && mailbox.address.as_deref() == Some(active.binding.sender.as_str())
            });
        if can_send == active.binding.can_send {
            return;
        }
        let Some(active) = self.drafts.active.as_mut() else {
            return;
        };
        active.binding.can_send = can_send;
        if matches!(active.phase, Phase::Editing) {
            if can_send && active.status == Some("mail.page.senderUnavailable") {
                active.status = None;
            } else if !can_send {
                active.status = Some("mail.page.senderUnavailable");
            }
        }
        self.drafts.editor.update(cx, |editor, cx| {
            editor.set_live_send_available(can_send, cx)
        });
        self.sync_editor_status(cx);
    }

    /// Читает исходное письмо и применяет общие правила адресов ответа.
    pub(super) fn answer_message(&mut self, request: &ComposeRequest, cx: &mut Context<Self>) {
        if self.mailbox_form_is_open() {
            return;
        }
        if self.restore_draft(cx) {
            return;
        }
        self.cancel_mailbox_navigation();
        let Ok(id) = Uuid::parse_str(&request.message.id) else {
            return;
        };
        let Some(summary) = self
            .reading
            .as_ref()
            .and_then(|reading| reading.summary.as_ref())
            .filter(|summary| summary.id == id)
        else {
            return;
        };
        let kind = request.kind;
        let Some(binding) = self.new_binding(summary.mailbox_id, kind != ComposeKind::Forward)
        else {
            self.draft_problem("mail.page.noDraftFolder", cx);
            return;
        };
        let revision = self.reader_revision;
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        self.drafts.open_task = Some(cx.spawn(async move |page, cx| {
            let result = runtime
                .request(move |services| async move {
                    services.mail.get_message(&owner, generation, id).await
                })
                .await;
            let _ = page.update(cx, |page, cx| {
                page.drafts.open_task = None;
                if page.reader_revision != revision
                    || page.drafts.active.is_some()
                    || page.mailbox_form_is_open()
                {
                    return;
                }
                match Problem::result(result) {
                    Ok(message) => {
                        let (reply, mode) = match kind {
                            ComposeKind::Reply => {
                                (ReplyMode::Reply, ComposeMode::Reply(Default::default()))
                            }
                            ComposeKind::ReplyAll => (
                                ReplyMode::ReplyAll,
                                ComposeMode::ReplyAll(Default::default()),
                            ),
                            ComposeKind::Forward => {
                                (ReplyMode::Forward, ComposeMode::Forward(Default::default()))
                            }
                        };
                        let address =
                            (!binding.sender.is_empty()).then_some(binding.sender.as_str());
                        let fields = reply_fields(&message, address, reply);
                        page.show_editor(binding, fields, mode, false, cx);
                    }
                    Err(problem) => page.draft_problem(problem.key(), cx),
                }
            });
        }));
    }

    /// Открывает свежую версию выбранного серверного черновика.
    fn open_draft(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if self.mailbox_form_is_open() {
            return;
        }
        if self.restore_draft(cx) {
            return;
        }
        self.cancel_mailbox_navigation();
        self.read_draft(id, None, cx);
    }

    /// Проверяет, открыта ли коллекция черновиков поверх физической папки.
    pub(super) fn shows_server_drafts(&self) -> bool {
        self.drafts.list.is_some()
    }

    /// Отменяет ещё не показанный черновик перед вводом пароля ящика.
    pub(super) fn cancel_pending_draft_open(&mut self) {
        self.drafts.open_task = None;
    }

    /// Читает серверную версию для открытия или явной замены после конфликта.
    fn read_draft(&mut self, id: Uuid, replacing: Option<Uuid>, cx: &mut Context<Self>) {
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        self.drafts.open_task = Some(cx.spawn(async move |page, cx| {
            let result = runtime.request(move |services| async move { services.mail.get_draft(&owner, generation, id).await }).await;
            let _ = page.update(cx, |page, cx| {
                page.drafts.open_task = None;
                let wanted = if let Some(incarnation) = replacing {
                    page.drafts.active.as_ref().is_some_and(|active| active.incarnation == incarnation
                        && matches!(active.phase, Phase::Conflict))
                } else {
                    page.drafts.list.is_some() && page.drafts.active.is_none()
                };
                if !wanted || page.mailbox_form_is_open() { return; }
                match Problem::result(result) {
                    Ok(draft) => {
                        let can_send = page.groups.iter().any(|group| matches!(&group.source,
                            GroupSource::External(account) if Some(account.id) == draft.mailbox_id && account.can_send()));
                        let binding = DraftBinding { id: draft.id, folder: draft.folder_id, mailbox: draft.mailbox_id, sender: draft.from_address, can_send };
                        page.show_editor(binding, draft.fields, ComposeMode::New, true, cx);
                    }
                    Err(problem) => {
                        if let Some(active) = &mut page.drafts.active {
                            active.status = Some(problem.key());
                            page.sync_editor_status(cx);
                        } else {
                            page.draft_problem(problem.key(), cx);
                        }
                    }
                }
            });
        }));
    }

    /// Разворачивает существующий редактор, сохраняя его несохранённые поля.
    fn restore_draft(&mut self, cx: &mut Context<Self>) -> bool {
        if self.drafts.active.is_none() {
            return false;
        }
        self.drafts
            .editor
            .update(cx, |editor, cx| editor.restore(cx));
        cx.notify();
        true
    }

    /// Начинает упорядоченную очередь сохранения для нового экземпляра диалога.
    fn show_editor(
        &mut self,
        binding: DraftBinding,
        fields: DraftFields,
        mode: ComposeMode,
        stored: bool,
        cx: &mut Context<Self>,
    ) {
        let (jobs, receiver) = mpsc::unbounded_channel();
        let incarnation = Uuid::new_v4();
        let status = (!binding.can_send).then_some("mail.page.senderUnavailable");
        let state = ComposeState {
            editable: true,
            stored,
            checking_delivery: false,
            reload_draft: false,
            status,
        };
        self.drafts.editor.update(cx, |editor, cx| {
            editor.open_live(
                mode,
                fields.clone(),
                binding.sender.clone(),
                binding.can_send,
                state,
                cx,
            )
        });
        DraftWriter {
            runtime: self.runtime.clone(),
            change: self.change_event(None),
            binding: binding.clone(),
            committed: stored.then(|| fields.clone()),
            create_uncertain: false,
        }
        .start(incarnation, receiver, cx);
        self.drafts.active = Some(EditingDraft {
            binding,
            incarnation,
            jobs,
            latest: fields,
            revision: 0,
            stored,
            stored_once: stored,
            phase: Phase::Editing,
            status,
        });
        self.drafts.problem = None;
        self.drafts.confirm_delete = false;
        self.sync_compose_attachments(cx);
        cx.notify();
    }

    /// Направляет действия редактора к одному исполнителю и не даёт отправить дважды.
    fn compose_event(&mut self, event: &ComposeEvent, cx: &mut Context<Self>) {
        match event {
            ComposeEvent::Edited => self.submit_draft(Intent::AutoSave, cx),
            ComposeEvent::Minimized => {
                self.submit_draft(Intent::AutoSave, cx);
                cx.notify();
            }
            ComposeEvent::Save => self.submit_draft(Intent::Save, cx),
            ComposeEvent::Send => self.submit_draft(Intent::Send, cx),
            ComposeEvent::Close => self.close_editor(cx),
            ComposeEvent::Delete => {
                self.drafts.confirm_delete = true;
                cx.notify();
            }
            ComposeEvent::Delivery => self.submit_draft(Intent::Check, cx),
            ComposeEvent::ReloadDraft => {
                if let Some(active) = &self.drafts.active
                    && matches!(active.phase, Phase::Conflict)
                {
                    self.read_draft(active.binding.id, Some(active.incarnation), cx);
                }
            }
            ComposeEvent::AttachFiles => self.choose_compose_attachments(cx),
            ComposeEvent::RemoveAttachment(urn) => self.remove_compose_attachment(urn, cx),
            ComposeEvent::Closed => {}
        }
    }

    /// Закрывает подтверждённую отправку или сначала сохраняет поля черновика.
    fn close_editor(&mut self, cx: &mut Context<Self>) {
        let Some(active) = self.drafts.active.as_ref() else {
            return;
        };
        match active.phase {
            Phase::Sent(_) | Phase::Unverified | Phase::Conflict => self.hide_editor(cx),
            Phase::Editing => {
                if !active.stored_once
                    && self.drafts.editor.read(cx).fields(cx, false) == Some(DraftFields::default())
                {
                    self.hide_editor(cx);
                } else {
                    self.submit_draft(Intent::Close, cx);
                }
            }
            Phase::Writing => {}
        }
    }

    /// Читает поля до отправки команды и фиксирует её версию.
    fn submit_draft(&mut self, intent: Intent, cx: &mut Context<Self>) {
        let Some(active) = self.drafts.active.as_mut() else {
            return;
        };
        if intent == Intent::Check {
            if !matches!(active.phase, Phase::Sent(_) | Phase::Unverified) {
                return;
            }
        } else if !matches!(active.phase, Phase::Editing) {
            return;
        }
        if intent == Intent::Send && !active.binding.can_send {
            return;
        }
        if !matches!(intent, Intent::AutoSave | Intent::Check)
            && self.drafts.editor.read(cx).attachment_upload_busy()
        {
            return;
        }
        let fields = if matches!(intent, Intent::Delete | Intent::Check) {
            active.latest.clone()
        } else {
            let Some(fields) = self
                .drafts
                .editor
                .read(cx)
                .fields(cx, intent == Intent::Send)
            else {
                if intent != Intent::AutoSave {
                    self.drafts
                        .editor
                        .update(cx, |editor, cx| editor.show_invalid(cx));
                }
                return;
            };
            fields
        };
        if intent == Intent::AutoSave && fields == active.latest {
            return;
        }
        if intent == Intent::Send
            && (fields.body.editable_text().trim().is_empty()
                || [
                    &fields.to_addresses,
                    &fields.cc_addresses,
                    &fields.bcc_addresses,
                ]
                .iter()
                .all(|group| group.is_empty()))
        {
            self.drafts
                .editor
                .update(cx, |editor, cx| editor.show_invalid(cx));
            return;
        }
        active.latest = fields.clone();
        active.revision = active.revision.wrapping_add(1);
        active.stored_once = true;
        active.status = Some("mail.page.saving");
        if !matches!(intent, Intent::AutoSave | Intent::Save) {
            active.phase = Phase::Writing;
            active.status = Some(match intent {
                Intent::Send => "mail.page.sendingDraft",
                Intent::Check => "mail.page.checkingDelivery",
                _ => "mail.page.saving",
            });
        }
        if active
            .jobs
            .send(Job {
                revision: active.revision,
                intent,
                fields,
            })
            .is_err()
        {
            active.phase = Phase::Editing;
            active.status = Some("mail.page.failed");
        }
        self.sync_editor_status(cx);
    }

    /// Обновляет только тот редактор, в котором ещё актуален результат команды.
    fn finish_draft_job(
        &mut self,
        incarnation: Uuid,
        job: Job,
        reply: Reply,
        stored: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(active) = self
            .drafts
            .active
            .as_mut()
            .filter(|active| active.incarnation == incarnation)
        else {
            return;
        };
        active.stored = stored;
        if active.revision != job.revision {
            self.sync_editor_status(cx);
            return;
        }
        match reply {
            Reply::Closed | Reply::Deleted => {
                self.hide_editor(cx);
                self.refresh_drafts(cx);
                return;
            }
            Reply::Saved => {
                active.phase = Phase::Editing;
                active.status = Some("mail.page.draftSaved");
                self.refresh_drafts(cx);
            }
            Reply::Delivery(status) => {
                active.phase = Phase::Sent(status);
                active.status = Some(delivery_key(status));
                self.refresh_drafts(cx);
                self.refresh_folders(cx);
                self.load_list(ListRequest::Refresh, cx);
            }
            Reply::StillDraft => {
                active.phase = Phase::Editing;
                active.status = Some("mail.page.stillDraft");
            }
            Reply::Failed(problem) => {
                if problem == Problem::Conflict {
                    active.phase = Phase::Conflict;
                    active.status = Some("mail.page.draftConflict");
                } else {
                    active.phase = Phase::Editing;
                    active.status = Some(problem.key());
                }
            }
            Reply::Unverified(problem) => {
                active.phase = Phase::Unverified;
                active.status = Some(problem.key());
            }
        }
        self.sync_editor_status(cx);
    }

    /// Обновляет подписи и доступность команд обычного диалога.
    fn sync_editor_status(&self, cx: &mut Context<Self>) {
        if let Some(active) = &self.drafts.active {
            let state = ComposeState {
                editable: matches!(active.phase, Phase::Editing),
                stored: active.stored,
                checking_delivery: matches!(
                    active.phase,
                    Phase::Sent(DeliveryStatus::Queued | DeliveryStatus::Failed)
                        | Phase::Unverified
                ),
                reload_draft: matches!(active.phase, Phase::Conflict),
                status: active.status,
            };
            self.drafts
                .editor
                .update(cx, |editor, cx| editor.set_live_state(state, cx));
            cx.notify();
        }
    }

    /// Закрывает диалог и освобождает только его очередь и состояние вложений.
    fn hide_editor(&mut self, cx: &mut Context<Self>) {
        self.drafts.active = None;
        self.drafts.confirm_delete = false;
        self.drafts
            .editor
            .update(cx, |editor, cx| editor.close_live(cx));
        cx.notify();
    }

    /// Оставляет сообщение об ошибке открытия рядом с командой редактора.
    fn draft_problem(&mut self, key: &'static str, cx: &mut Context<Self>) {
        self.drafts.problem = Some(key);
        cx.notify();
    }

    /// Открывает коллекцию Workspace для ящика выбранной папки.
    fn open_drafts(&mut self, cx: &mut Context<Self>) {
        self.cancel_mailbox_navigation();
        self.close_reader(false, cx);
        self.clear_bulk_selection();
        let scope = self
            .selected_mailbox()
            .map_or(MessageScope::WorkspaceOnly, MessageScope::Mailbox);
        self.drafts.list = Some(DraftList {
            scope,
            rows: Vec::new(),
            next: None,
            load: Load::Loading,
            more: false,
        });
        self.load_drafts(false, cx);
    }

    /// Возвращает физическую папку и отменяет запросы списка черновиков.
    pub(super) fn leave_drafts(&mut self) {
        if self.drafts.list.take().is_some() {
            self.drafts.list_task = None;
            self.drafts.open_task = None;
            self.drafts.list_revision = self.drafts.list_revision.wrapping_add(1);
        }
    }

    /// Обновляет открытую коллекцию после подтверждённой команды.
    pub(super) fn refresh_drafts(&mut self, cx: &mut Context<Self>) {
        if self.drafts.list.is_some() {
            self.load_drafts(false, cx);
        }
    }

    /// Читает страницу черновиков по собственному маркеру коллекции.
    fn load_drafts(&mut self, more: bool, cx: &mut Context<Self>) {
        let Some(list) = self.drafts.list.as_mut() else {
            return;
        };
        let marker = if more {
            let Some(marker) = &list.next else {
                return;
            };
            if self.drafts.list_task.is_some() {
                return;
            }
            Some(marker.clone())
        } else {
            None
        };
        list.load = Load::Loading;
        list.more = more;
        let scope = list.scope;
        self.drafts.list_revision = self.drafts.list_revision.wrapping_add(1);
        let revision = self.drafts.list_revision;
        let runtime = self.runtime.clone();
        let AccountSession { owner, generation } = self.session.clone();
        self.drafts.list_task = Some(cx.spawn(async move |page, cx| {
            let result = runtime
                .request(move |services| async move {
                    services
                        .mail
                        .list_drafts(&owner, generation, scope, PAGE_SIZE, marker.as_ref())
                        .await
                })
                .await;
            let _ = page.update(cx, |page, cx| {
                if page.drafts.list_revision != revision {
                    return;
                }
                page.drafts.list_task = None;
                let Some(list) = &mut page.drafts.list else {
                    return;
                };
                match Problem::result(result) {
                    Ok(mut response) => {
                        if !more {
                            list.rows.clear();
                        }
                        let mut present: HashSet<_> = list.rows.iter().map(|row| row.id).collect();
                        list.rows.extend(
                            response
                                .drafts
                                .drain(..)
                                .filter(|row| present.insert(row.id)),
                        );
                        list.next = response.next;
                        list.load = Load::Ready;
                    }
                    Err(Problem::Missing) if more => {
                        list.load = Load::Failed(Problem::Refresh);
                        list.more = false;
                    }
                    Err(problem) => list.load = Load::Failed(problem),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    /// Сохраняет фокус до открытия редактора и восстанавливает его после выхода.
    pub(super) fn sync_editor_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editor = self.drafts.editor.read(cx);
        let modal = editor.is_visible() && !editor.is_minimized();
        if modal && !self.drafts.modal {
            self.drafts.previous_focus = window.focused(cx);
        }
        if !modal
            && self.drafts.modal
            && let Some(focus) = self.drafts.previous_focus.take()
        {
            window.focus(&focus);
        }
        self.drafts.modal = modal;
    }
}

/// Отображает только подтверждённые состояния отправки SMTP.
pub(super) fn delivery_key(status: DeliveryStatus) -> &'static str {
    match status {
        DeliveryStatus::Queued => "mail.page.deliveryQueued",
        DeliveryStatus::Sent => "mail.page.deliverySent",
        DeliveryStatus::Failed => "mail.page.deliveryFailed",
        _ => "mail.page.unknownWrite",
    }
}

//! Связывает формы управления ящиками с рабочим потоком почты.
//! Хранит идентификатор попытки и применяет только результат ещё открытой формы.

mod sender;
mod view;

use gpui::{Subscription, Window};
use workspace_core::mail::{ConnectMailbox, MailboxConnection, MailboxEndpoint, MailboxStatus};

use super::{mailbox_form::*, *};
use sender::ComposeMailbox;

/// Состояние подключения и выбора отправителя в одном открытом разделе.
pub(super) struct Connections {
    form: Option<OpenForm>, // Текущая форма или None, когда ящики показаны без диалога.
    closing: Option<Entity<MailboxForm>>, // Закрытая форма ещё должна вернуть фокус.
    menu: Option<Uuid>,     // Ящик с показанным списком действий.
    connect_focus: FocusHandle, // Фокус общей кнопки подключения на экране или в сайдбаре.
    compose_focus: FocusHandle, // Фокус кнопки «Написать».
    sender_focus: FocusHandle, // Фокус первого действия при выборе отправителя.
    sender_cancel_focus: FocusHandle, // Фокус отмены ожидания или выбора адреса.
    menu_focus: [FocusHandle; 2], // Фокус смены пароля и отключения в раскрытом меню.
    focus_sender: bool,     // Следующий кадр должен передать фокус выбору отправителя.
    compose: Option<ComposeMailbox>, // Намерение открыть письмо после выбора или подготовки ящика.
    inbox: Option<Uuid>,    // Ящик для первого перехода из пустой почты.
}

/// Форма и снимок несекретных параметров, необходимых при сверке.
struct OpenForm {
    entity: Entity<MailboxForm>, // Отдельный диалог с маскированным паролем.
    target: FormTarget,          // Действие, подтверждаемое этой формой.
    attempt: Option<ConnectionAttempt>, // UUID и настройки последней команды создания.
    pending: bool,               // Пока идёт запрос, повторные действия игнорируются.
    uncertain: bool,             // Ответ записи потерян, параметры предыдущей попытки защищены.
    _events: Subscription,       // Подписка существует, пока открыта эта форма.
}

/// Отличает новое подключение от изменений конкретной записи.
#[derive(Clone, Copy)]
enum FormTarget {
    Connect { open_inbox: bool }, // После первой настройки пустой экран может открыть входящие.
    Password(Uuid),               // Ящик, которому меняют пароль или возобновляют синхронизацию.
    Disable(Uuid),                // Ящик, у которого прекращают синхронизацию.
}

/// Копия только тех полей попытки, которые сервер позволяет подтвердить чтением.
#[derive(Clone)]
struct ConnectionAttempt {
    id: Uuid,                 // Один UUID используется при повторе неопределённой команды.
    email: String,            // Адрес из проверяемой карточки.
    username: Option<String>, // Если отсутствует, при сравнении используется адрес.
    imap: MailboxEndpoint,    // Сервер входящей почты.
    smtp: MailboxEndpoint,    // Сервер исходящей почты.
}

/// Отделяет запрос с секретом от повторного чтения уже известного UUID.
enum Operation {
    Connect(ConnectMailbox), // Первое создание или явный повтор с тем же UUID.
    Password { id: Uuid, password: String }, // Замена пароля в одном рабочем запросе.
    Disable(Uuid),           // Остановка синхронизации.
    CheckConnection(ConnectionAttempt), // Чтение подтверждённой сервером настройки.
    CheckPassword(Uuid),     // Обновление статуса, которое не доказывает замену пароля.
    CheckDisable(Uuid),      // Проверка сохранённого флага отключения.
}

impl Operation {
    /// Выполняет команду через Core с токеном исходного поколения.
    async fn execute(
        self,
        mail: workspace_core::mail::MailClient,
        AccountSession { owner, generation }: AccountSession,
    ) -> Result<Mailbox, MailError> {
        match self {
            Self::Connect(request) => mail.connect_mailbox(&owner, generation, &request).await,
            Self::Password { id, password } => {
                mail.update_mailbox_password(&owner, generation, id, &password)
                    .await
            }
            Self::Disable(id) => mail.disable_mailbox(&owner, generation, id).await,
            Self::CheckConnection(attempt) => {
                mail.confirm_mailbox_connection(
                    &owner,
                    generation,
                    MailboxConnection {
                        id: attempt.id,
                        email: &attempt.email,
                        username: attempt.username.as_deref(),
                        imap: &attempt.imap,
                        smtp: &attempt.smtp,
                    },
                )
                .await
            }
            Self::CheckPassword(id) => {
                mail.get_mailbox(&owner, generation, id).await?;
                Err(MailError::UnknownWrite)
            }
            Self::CheckDisable(id) => {
                let mailbox = mail.get_mailbox(&owner, generation, id).await?;
                if mailbox.disabled {
                    Ok(mailbox)
                } else {
                    Err(MailError::UnknownWrite)
                }
            }
        }
    }
}

impl Connections {
    /// Создаёт фокус клавиатурных входов без открытой формы.
    pub(super) fn new(cx: &mut Context<LiveMail>) -> Self {
        Self {
            form: None,
            closing: None,
            menu: None,
            connect_focus: cx.focus_handle().tab_stop(true),
            compose_focus: cx.focus_handle().tab_stop(true),
            sender_focus: cx.focus_handle().tab_stop(true),
            sender_cancel_focus: cx.focus_handle().tab_stop(true),
            menu_focus: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            focus_sender: false,
            compose: None,
            inbox: None,
        }
    }
}

impl LiveMail {
    /// Находит ящик в снимке текущего входа.
    pub(super) fn connected_mailbox(&self, id: Uuid) -> Option<&Mailbox> {
        self.connected_mailboxes().find(|mailbox| mailbox.id == id)
    }

    /// Перечисляет только внешние ящики текущего входа, включая отключённые.
    pub(super) fn connected_mailboxes(&self) -> impl Iterator<Item = &Mailbox> {
        self.groups.iter().filter_map(|group| match &group.source {
            GroupSource::External(mailbox) => Some(mailbox),
            _ => None,
        })
    }

    /// Читает готовность из отрисованного снимка, а не напрямую из тестового сервера.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_ready_mailbox(&self, id: Uuid) -> bool {
        self.connected_mailbox(id).is_some_and(Mailbox::can_send)
    }

    /// Возвращает фокус общей кнопки «Написать».
    pub(super) fn compose_focus(&self) -> &FocusHandle {
        &self.connections.compose_focus
    }

    /// Проверяет, занял ли фокус диалог с маскированным паролем.
    pub(super) fn mailbox_form_is_open(&self) -> bool {
        self.connections.form.is_some()
    }

    /// Запускает одну форму подключения из пустой почты, сайдбара или редактора.
    fn open_connect_form(&mut self, from_compose: bool, cx: &mut Context<Self>) {
        if self.connections.form.is_some() {
            return;
        }
        let open_inbox = !from_compose
            && self.connected_mailboxes().next().is_none()
            && self.folder.is_none()
            && self.starred_scope.is_none()
            && self.reading.is_none();
        self.cancel_mailbox_navigation();
        let focus = if from_compose {
            self.connections.compose = Some(ComposeMailbox::Connect);
            self.connections.compose_focus.clone()
        } else {
            self.connections.connect_focus.clone()
        };
        self.open_mailbox_form(
            FormTarget::Connect { open_inbox },
            MailboxFormMode::Connect,
            focus,
            cx,
        );
    }

    /// Открывает действие только для того ящика, статус которого ещё есть в снимке.
    fn open_mailbox_action(
        &mut self,
        target: FormTarget,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) {
        let id = match target {
            FormTarget::Password(id) | FormTarget::Disable(id) => id,
            FormTarget::Connect { .. } => return,
        };
        let Some(mailbox) = self.connected_mailbox(id) else {
            return;
        };
        if mailbox.provider != "imap_smtp" {
            return;
        }
        let address = mailbox.address.clone().unwrap_or_default();
        let mode = match target {
            FormTarget::Password(_) => MailboxFormMode::Password {
                address,
                reconnect: mailbox.disabled,
            },
            _ => MailboxFormMode::Disable { address },
        };
        // Редактор не должен перехватывать фокус, пока пользователь вводит пароль.
        let reconnecting_sender = matches!(target, FormTarget::Password(_))
            && matches!(self.connections.compose, Some(ComposeMailbox::Choose(Some(selected))) if selected == id);
        if !reconnecting_sender {
            self.cancel_mailbox_navigation();
        }
        self.open_mailbox_form(target, mode, focus, cx);
    }

    /// Хранит единственный диалог. Подписка связывает ответ только с этой формой.
    fn open_mailbox_form(
        &mut self,
        target: FormTarget,
        mode: MailboxFormMode,
        focus: FocusHandle,
        cx: &mut Context<Self>,
    ) {
        if self.connections.form.is_some() {
            return;
        }
        self.cancel_pending_draft_open();
        let form = cx.new(|cx| MailboxForm::new(mode, self.language, Some(focus), cx));
        let events = cx.subscribe(&form, |page, _, event, cx| {
            page.mailbox_form_event(event, cx)
        });
        self.connections.form = Some(OpenForm {
            entity: form,
            target,
            attempt: None,
            pending: false,
            uncertain: false,
            _events: events,
        });
        self.connections.menu = None;
        cx.notify();
    }

    /// Передаёт действие формы в очередь и запрещает повторный запрос до результата.
    fn mailbox_form_event(&mut self, event: &MailboxFormEvent, cx: &mut Context<Self>) {
        if matches!(event, MailboxFormEvent::Cancel) {
            if matches!(self.connections.compose, Some(ComposeMailbox::Connect)) {
                self.connections.compose = None;
            }
            self.close_mailbox_form(cx);
            return;
        }
        let Some(form) = self.connections.form.as_mut().filter(|form| !form.pending) else {
            return;
        };
        let checking = matches!(event, MailboxFormEvent::CheckStatus);
        let operation = match (event, form.target) {
            (MailboxFormEvent::Connect(fields), FormTarget::Connect { .. }) => {
                let id = form
                    .attempt
                    .as_ref()
                    .map_or_else(Uuid::new_v4, |attempt| attempt.id);
                let attempt = ConnectionAttempt {
                    id,
                    email: fields.email.clone(),
                    username: fields.username.clone(),
                    imap: fields.imap.clone(),
                    smtp: fields.smtp.clone(),
                };
                form.attempt = Some(attempt);
                Operation::Connect(ConnectMailbox {
                    id,
                    email: fields.email.clone(),
                    username: fields.username.clone(),
                    password: fields.password.clone(),
                    imap: fields.imap.clone(),
                    smtp: fields.smtp.clone(),
                })
            }
            (MailboxFormEvent::UpdatePassword(password), FormTarget::Password(id)) => {
                Operation::Password {
                    id,
                    password: password.clone(),
                }
            }
            (MailboxFormEvent::Disable, FormTarget::Disable(id)) => Operation::Disable(id),
            (MailboxFormEvent::CheckStatus, FormTarget::Connect { .. }) => {
                let Some(attempt) = &form.attempt else { return };
                Operation::CheckConnection(attempt.clone())
            }
            (MailboxFormEvent::CheckStatus, FormTarget::Password(id)) => {
                Operation::CheckPassword(id)
            }
            (MailboxFormEvent::CheckStatus, FormTarget::Disable(id)) => Operation::CheckDisable(id),
            _ => return,
        };
        form.pending = true;
        form.entity.update(cx, |form, cx| {
            form.set_state(MailboxFormState::Pending, cx);
            form.clear_secret(cx);
        });
        let form_id = form.entity.entity_id();
        let runtime = self.runtime.clone();
        let mut change = self.change_event(None);
        change.mailboxes = true;
        cx.spawn(async move |view, cx| {
            let reply = runtime
                .write_mail(change, move |mail, session| {
                    operation.execute(mail, session)
                })
                .await;
            let _ = view.update(cx, |page, cx| {
                page.finish_mailbox_form(form_id, checking, Problem::result(reply), cx);
            });
        })
        .detach();
    }

    /// Применяет подтверждение только к исходному диалогу и перечитывает каталог.
    fn finish_mailbox_form(
        &mut self,
        form_id: gpui::EntityId,
        checking: bool,
        reply: Result<Mailbox, Problem>,
        cx: &mut Context<Self>,
    ) {
        let Some(form) = self
            .connections
            .form
            .as_mut()
            .filter(|form| form.entity.entity_id() == form_id)
        else {
            if reply.is_ok() || matches!(reply, Err(Problem::Unknown)) {
                self.refresh_folder_snapshot(true, cx);
            }
            return;
        };
        form.pending = false;
        match reply {
            Ok(mailbox) => {
                let id = mailbox.id;
                match form.target {
                    FormTarget::Connect { .. }
                        if matches!(self.connections.compose, Some(ComposeMailbox::Connect)) =>
                    {
                        self.connections.compose = Some(ComposeMailbox::Await(id));
                    }
                    FormTarget::Connect { open_inbox: true } => self.connections.inbox = Some(id),
                    FormTarget::Password(_) if matches!(self.connections.compose, Some(ComposeMailbox::Choose(Some(selected))) if selected == id) =>
                    {
                        self.connections.compose = Some(ComposeMailbox::Await(id));
                    }
                    _ => {}
                }
                self.close_mailbox_form(cx);
                self.apply_mailbox_reply(mailbox, cx);
                self.refresh_folder_snapshot(true, cx);
                self.continue_mailbox_compose(cx);
            }
            Err(problem) => {
                let unknown =
                    problem == Problem::Unknown || (form.uncertain && problem != Problem::Conflict);
                let state = if unknown {
                    MailboxFormState::Unconfirmed("mail.mailboxForm.unknownResult")
                } else {
                    form.attempt = None;
                    MailboxFormState::Failed(form_problem(problem, form.target))
                };
                form.uncertain = unknown;
                form.entity.update(cx, |form, cx| form.set_state(state, cx));
                if checking || unknown {
                    self.refresh_folder_snapshot(true, cx);
                }
            }
        }
        cx.notify();
    }

    /// Показывает подтверждённую запись сразу, не дожидаясь общего журнала событий.
    fn apply_mailbox_reply(&mut self, mailbox: Mailbox, cx: &mut Context<Self>) {
        if let Some(group) = self.groups.iter_mut().find(
            |group| matches!(&group.source, GroupSource::External(old) if old.id == mailbox.id),
        ) {
            group.source = GroupSource::External(mailbox);
        } else {
            let position = self
                .groups
                .iter()
                .position(|group| !matches!(group.source, GroupSource::External(_)))
                .unwrap_or(self.groups.len());
            self.groups.insert(
                position,
                Group::new(GroupSource::External(mailbox), Vec::new(), cx),
            );
        }
        self.update_mailbox_sender(cx);
    }

    /// Снимает форму и откладывает возврат фокуса до кадра с доступным окном.
    fn close_mailbox_form(&mut self, cx: &mut Context<Self>) {
        if let Some(form) = self.connections.form.take() {
            form.entity.update(cx, |form, cx| form.clear_secret(cx));
            self.connections.closing = Some(form.entity);
            cx.notify();
        }
    }

    /// Убирает пароль перед уходом из раздела или переходом в другой вход.
    pub(in crate::gpui_client) fn clear_mailbox_secret(&self, cx: &mut Context<Self>) {
        if let Some(form) = &self.connections.form {
            form.entity.update(cx, |form, cx| form.clear_secret(cx));
        }
    }

    /// Обновляет язык уже открытой формы без сброса несекретных полей.
    pub(super) fn localize_mailbox_form(&self, cx: &mut Context<Self>) {
        if let Some(form) = &self.connections.form {
            form.entity
                .update(cx, |form, cx| form.set_language(self.language, cx));
        }
    }

    /// Возвращает фокус в точку входа после закрытия диалога.
    pub(super) fn sync_connection_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(form) = self.connections.closing.take() {
            form.update(cx, |form, cx| form.close(window, cx));
        }
        if std::mem::take(&mut self.connections.focus_sender) {
            window.focus(&self.connections.sender_focus);
        }
    }

    /// Выбирает входящие только после появления папки первого подключения.
    pub(super) fn open_connected_inbox(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(id) = self.connections.inbox else {
            return false;
        };
        let inbox = self
            .groups
            .iter()
            .flat_map(|group| &group.folders)
            .find(|folder| {
                folder.data.mailbox_id == Some(id) && folder.data.kind == FolderKind::Inbox
            })
            .map(|folder| folder.data.id);
        let Some(inbox) = inbox else { return false };
        self.connections.inbox = None;
        self.select_folder(inbox, cx);
        true
    }

    /// Убирает автоматический переход, когда пользователь явно выбрал другой маршрут.
    pub(super) fn cancel_mailbox_navigation(&mut self) {
        self.connections.compose = None;
        self.connections.inbox = None;
        self.connections.focus_sender = false;
    }
}

/// Подбирает безопасную подсказку команды, не показывая серверный текст ошибки.
fn form_problem(problem: Problem, target: FormTarget) -> &'static str {
    match (problem, target) {
        (Problem::Invalid | Problem::Conflict, FormTarget::Disable(_)) => {
            "mail.connections.disableRejected"
        }
        (Problem::Forbidden, _) => "mail.mailboxForm.forbidden",
        (Problem::Missing, _) => "mail.mailboxForm.notFound",
        (Problem::Temporary, _) => "mail.mailboxForm.unavailable",
        (Problem::Invalid | Problem::Conflict, _) => "mail.mailboxForm.invalidSettings",
        (Problem::Session, _) => "mail.page.sessionUnavailable",
        _ => "mail.mailboxForm.requestFailed",
    }
}

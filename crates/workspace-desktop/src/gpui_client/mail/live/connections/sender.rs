//! Продолжает «Написать» через подключение, ожидание и выбор отправителя.
//! После выбора готовит папку черновиков только для этого ящика.

use super::*;

/// Запоминает следующий шаг нового письма в пределах текущей страницы.
#[derive(Clone, Copy)]
pub(super) enum ComposeMailbox {
    Connect,                             // Открыта форма первого подключения.
    Choose(Option<Uuid>), // Пользователь выбирает адрес или восстанавливает указанный ящик.
    Await(Uuid),          // Ящик ещё проверяется и может стать готовым по событию.
    Prepare { id: Uuid, attempt: Uuid }, // Готовится папка. UUID различает старые ответы.
    Retry(Uuid),          // Сбой подготовки. Можно повторить с тем же ящиком.
}

impl LiveMail {
    /// Использует текущий ящик либо явно предлагает выбор до создания черновика.
    pub(in crate::gpui_client::mail::live) fn choose_compose_mailbox(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.directory, Load::Ready) || self.connections.form.is_some() {
            return;
        }
        if let Some(intent) = self.connections.compose {
            match intent {
                ComposeMailbox::Choose(_) => {
                    self.connections.focus_sender = true;
                    cx.notify();
                }
                ComposeMailbox::Await(_) => self.refresh_folder_snapshot(true, cx),
                ComposeMailbox::Retry(id) => self.use_compose_mailbox(id, cx),
                _ => {}
            }
            return;
        }
        if let Some(id) = self.selected_mailbox() {
            self.use_compose_mailbox(id, cx);
            return;
        }
        let ready: Vec<_> = self
            .connected_mailboxes()
            .filter(|mailbox| mailbox.can_send())
            .map(|mailbox| mailbox.id)
            .collect();
        match ready.as_slice() {
            [id] => self.use_compose_mailbox(*id, cx),
            [] => {
                let (only, multiple) = {
                    let mut all = self.connected_mailboxes();
                    (all.next().map(|mailbox| mailbox.id), all.next().is_some())
                };
                match (only, multiple) {
                    (None, _) => self.open_connect_form(true, cx),
                    (Some(id), false) => self.use_compose_mailbox(id, cx),
                    _ => self.show_sender_picker(None, cx),
                }
            }
            _ => self.show_sender_picker(None, cx),
        }
    }

    /// Продвигает выбранный ящик до редактора или объясняет, что его пока блокирует.
    pub(super) fn use_compose_mailbox(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(mailbox) = self.connected_mailbox(id) else {
            self.show_sender_picker(None, cx);
            return;
        };
        if mailbox.can_send() {
            self.prepare_compose_folder(id, cx);
        } else if mailbox_checking(mailbox) {
            self.connections.compose = Some(ComposeMailbox::Await(id));
            cx.notify();
        } else {
            self.show_sender_picker(Some(id), cx);
        }
    }

    /// Открывает выбор адреса и переводит фокус к его первому доступному действию.
    fn show_sender_picker(&mut self, preferred: Option<Uuid>, cx: &mut Context<Self>) {
        self.connections.compose = Some(ComposeMailbox::Choose(preferred));
        self.connections.focus_sender = true;
        cx.notify();
    }

    /// Продолжает только ожидание нынешнего отправителя после обновления снимка.
    pub(in crate::gpui_client::mail::live) fn continue_mailbox_compose(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        if self.connections.form.is_some() {
            return;
        }
        let id = match self.connections.compose {
            Some(ComposeMailbox::Await(id)) => Some(id),
            Some(ComposeMailbox::Choose(Some(id))) => self
                .connected_mailbox(id)
                .filter(|mailbox| mailbox.can_send())
                .map(|mailbox| mailbox.id),
            _ => None,
        };
        if let Some(id) = id {
            self.use_compose_mailbox(id, cx);
        }
    }

    /// Использует подтверждённую папку или запускает её подготовку по штатному API.
    fn prepare_compose_folder(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if self.open_mailbox_draft(id, None, cx) {
            self.connections.compose = None;
            return;
        }
        let attempt = Uuid::new_v4();
        self.connections.compose = Some(ComposeMailbox::Prepare { id, attempt });
        let runtime = self.runtime.clone();
        let change = self.change_event(None);
        cx.spawn(async move |view, cx| {
            let reply = runtime
                .write_mail(
                    change,
                    move |mail, AccountSession { owner, generation }| async move {
                        mail.ensure_system_folder(&owner, generation, id, FolderKind::Drafts)
                            .await
                    },
                )
                .await;
            let _ = view.update(cx, |page, cx| {
                page.finish_compose_folder(id, attempt, Problem::result(reply), cx)
            });
        })
        .detach();
        cx.notify();
    }

    /// Показывает редактор только для ещё ожидаемой подготовки и проверенного ящика.
    fn finish_compose_folder(
        &mut self,
        id: Uuid,
        attempt: Uuid,
        reply: Result<Folder, Problem>,
        cx: &mut Context<Self>,
    ) {
        let wanted = self.connections.form.is_none()
            && matches!(self.connections.compose, Some(ComposeMailbox::Prepare { id: selected, attempt: active }) if selected == id && active == attempt);
        match reply {
            Ok(folder) => {
                if wanted {
                    if self.open_mailbox_draft(id, Some(&folder), cx) {
                        self.connections.compose = None;
                    } else {
                        self.use_compose_mailbox(id, cx);
                    }
                }
                self.refresh_folders(cx);
            }
            Err(_) if wanted => self.connections.compose = Some(ComposeMailbox::Retry(id)),
            Err(_) => {}
        }
        cx.notify();
    }
}

/// Отличает проверку подходящего подключения от ошибки и отключённого состояния.
pub(super) fn mailbox_checking(mailbox: &Mailbox) -> bool {
    mailbox.provider == "imap_smtp"
        && !mailbox.disabled
        && matches!(mailbox.status, MailboxStatus::New | MailboxStatus::Syncing)
}

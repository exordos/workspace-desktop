//! Последовательно сохраняет версии одного черновика и сверяет отправку по его UUID.

use std::time::Duration;

use tokio::sync::mpsc::UnboundedReceiver;
use workspace_core::mail::{DeliveryStatus, DraftFields, MailError, MessageDetails};

use super::{DraftBinding, LiveMail, Problem};
use crate::gpui_client::{
    contracts::AccountSession,
    runtime::{MailChange, RuntimeClient},
};
use gpui::Context;
use uuid::Uuid;

/// Действие рабочего редактора. Запись выполняется перед переходом или отправкой.
#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Intent {
    AutoSave, // Очередная версия ввода. Соседние версии можно объединить.
    Save,     // Явное сохранение открытого черновика.
    Close,    // Сохранение с последующим закрытием редактора.
    Send,     // Сохранение последней версии и постановка SMTP в очередь.
    Delete,   // Удаление текущего серверного черновика.
    Check,    // Чтение результата отправки без вызова POST.
}

/// Одна версия полей с требуемой командой.
pub(super) struct Job {
    pub revision: u64,       // Порядок намерений одного редактора.
    pub intent: Intent,      // Действие после подготовки полей.
    pub fields: DraftFields, // Поля на момент команды.
}

/// Наблюдаемый результат работы с черновиком или исходящим письмом.
pub(super) enum Reply {
    Saved,                    // Сервер подтвердил черновик.
    Closed,                   // Поля сохранены, можно закрыть диалог.
    Deleted,                  // Сервер подтвердил удаление.
    Delivery(DeliveryStatus), // Текущее состояние SMTP по тому же UUID.
    StillDraft,               // После проверки сервер показывает черновик.
    Failed(Problem),          // До отправки письмо осталось доступно для правки.
    Unverified(Problem),      // Итог отправки может быть записан, доступна сверка.
}

/// Одна очередь и последнее подтверждённое содержимое редактора.
pub(super) struct DraftWriter {
    pub runtime: RuntimeClient,         // Выполняет запросы в фоне.
    pub change: MailChange,             // Привязка к исходному входу и экрану.
    pub binding: DraftBinding,          // Идентификатор ресурса и выбранная папка.
    pub committed: Option<DraftFields>, // Поля, сохранение которых подтверждено.
    pub create_uncertain: bool,         // Создание могло произойти до сбоя ответа.
}

impl DraftWriter {
    /// Принимает последнюю набранную версию и выполняет команды строго по порядку.
    pub(super) fn start(
        self,
        incarnation: Uuid,
        mut jobs: UnboundedReceiver<Job>,
        cx: &mut Context<LiveMail>,
    ) {
        cx.spawn(async move |page, cx| {
            let mut writer = self;
            while let Some(mut job) = jobs.recv().await {
                if job.intent == Intent::AutoSave {
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    while let Ok(latest) = jobs.try_recv() {
                        job = latest;
                        if job.intent != Intent::AutoSave {
                            break;
                        }
                    }
                }
                let reply = writer.execute(&job).await;
                let _ = page.update(cx, |page, cx| {
                    page.finish_draft_job(incarnation, job, reply, writer.committed.is_some(), cx);
                });
            }
        })
        .detach();
    }

    /// Выполняет одно намерение, сохраняя версию перед отправкой.
    async fn execute(&mut self, job: &Job) -> Reply {
        if job.intent == Intent::Check {
            return self.check_delivery().await;
        }
        if job.intent == Intent::Delete {
            let id = self.binding.id;
            return match Problem::result(
                self.runtime
                    .write_mail(
                        self.change.clone(),
                        move |mail, AccountSession { owner, generation }| async move {
                            mail.delete_draft(&owner, generation, id).await
                        },
                    )
                    .await,
            ) {
                Ok(()) => Reply::Deleted,
                Err(problem) => Reply::Failed(problem),
            };
        }
        if let Err(problem) = self.save(&job.fields).await {
            return Reply::Failed(problem);
        }
        match job.intent {
            Intent::AutoSave | Intent::Save => Reply::Saved,
            Intent::Close => Reply::Closed,
            Intent::Send => self.send(job.fields.clone()).await,
            Intent::Delete | Intent::Check => unreachable!(),
        }
    }

    /// Сохраняет отличающиеся поля с исходным UUID, даже если первый ответ потерян.
    async fn save(&mut self, fields: &DraftFields) -> Result<(), Problem> {
        if self.committed.as_ref() == Some(fields) {
            return Ok(());
        }
        let binding = self.binding.clone();
        let expected = self.committed.clone();
        let existing = expected.is_some();
        let uncertain = self.create_uncertain;
        let fields_for_request = fields.clone();
        let reply = self
            .runtime
            .write_mail(
                self.change.clone(),
                move |mail, AccountSession { owner, generation }| async move {
                    if uncertain {
                        match mail.get_draft(&owner, generation, binding.id).await {
                            Ok(draft)
                                if draft.folder_id == binding.folder
                                    && draft.mailbox_id == binding.mailbox =>
                            {
                                if draft.fields == fields_for_request {
                                    return Ok(draft);
                                }
                                return mail
                                    .update_draft(
                                        &owner,
                                        generation,
                                        binding.id,
                                        &draft.fields,
                                        &fields_for_request,
                                    )
                                    .await;
                            }
                            Ok(_) => return Err(MailError::Conflict),
                            Err(MailError::NotFound) => {}
                            Err(error) => return Err(error),
                        }
                    }
                    if let Some(expected) = expected {
                        mail.update_draft(
                            &owner,
                            generation,
                            binding.id,
                            &expected,
                            &fields_for_request,
                        )
                        .await
                    } else {
                        mail.create_draft(
                            &owner,
                            generation,
                            binding.id,
                            binding.folder,
                            &fields_for_request,
                        )
                        .await
                    }
                },
            )
            .await;
        match Problem::result(reply) {
            Ok(_) => {
                self.committed = Some(fields.clone());
                self.create_uncertain = false;
                Ok(())
            }
            Err(problem) => {
                if problem == Problem::Unknown && !existing {
                    self.create_uncertain = true;
                }
                Err(problem)
            }
        }
    }

    /// Выполняет единственную попытку отправки уже сохранённой версии.
    async fn send(&self, fields: DraftFields) -> Reply {
        let id = self.binding.id;
        let reply = self
            .runtime
            .write_mail(
                self.change.clone(),
                move |mail, AccountSession { owner, generation }| async move {
                    mail.send_draft(&owner, generation, id, &fields).await
                },
            )
            .await;
        match Problem::result(reply) {
            Ok(message) => Self::delivery(message),
            Err(Problem::Unknown) => Reply::Unverified(Problem::Unknown),
            Err(problem) => Reply::Failed(problem),
        }
    }

    /// Проверяет письмо и при его отсутствии проверяет, сохранился ли черновик.
    async fn check_delivery(&self) -> Reply {
        let id = self.binding.id;
        let AccountSession { owner, generation } = self.change.session.clone();
        let reply = self
            .runtime
            .request(move |services| async move {
                match services.mail.get_message(&owner, generation, id).await {
                    Ok(message) => Ok(Self::delivery(message)),
                    Err(MailError::NotFound) => services
                        .mail
                        .get_draft(&owner, generation, id)
                        .await
                        .map(|_| Reply::StillDraft),
                    Err(error) => Err(error),
                }
            })
            .await;
        Problem::result(reply).unwrap_or_else(Reply::Unverified)
    }

    /// Сохраняет только статусы, которые описывают подтверждённую отправку.
    fn delivery(message: MessageDetails) -> Reply {
        match message.summary.delivery_status {
            status @ (DeliveryStatus::Queued | DeliveryStatus::Sent | DeliveryStatus::Failed) => {
                Reply::Delivery(status)
            }
            _ => Reply::Unverified(Problem::Unknown),
        }
    }
}

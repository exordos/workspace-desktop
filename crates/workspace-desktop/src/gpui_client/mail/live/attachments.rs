//! Связывает вложения письма и черновика с файловым API и системными диалогами.
//! Читает метаданные, принимает выбранные файлы и сохраняет подтверждённые оригиналы.

use std::{
    fs::File,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

use gpui::PathPromptOptions;
use workspace_core::mail::{MAX_MAIL_ATTACHMENT_BYTES, MailAttachment, MailAttachmentDownload};

use super::super::{
    compose::attachments_live::AttachmentProblem, reader::ReaderAttachmentStatus as FileStatus,
};
use super::*;

/// Файловые запросы для видимого письма и его текущего экземпляра.
#[derive(Default)]
pub(super) struct PageAttachments {
    reader_id: Option<Uuid>,          // UUID письма со строками вложений.
    reader_urns: Vec<String>,         // Подтверждённые ссылки этого письма.
    revision: u64,                    // Меняется при замене строк или закрытии письма.
    metadata: Option<Task<()>>,       // Отменяемый запрос метаданных.
    saving: Option<SavingAttachment>, // Системный диалог или сохранение одного оригинала.
}

/// Удерживает задачу и запрещает публикацию файла после ухода из письма.
struct SavingAttachment {
    cancelled: Arc<Mutex<bool>>, // Выход и публикация согласуются под одной блокировкой.
    _task: Task<()>,             // Диалог, запрос и запись, пока открыт источник.
}

impl Drop for SavingAttachment {
    /// Закрывает доступ к публикации перед отменой задачи GPUI.
    fn drop(&mut self) {
        *self
            .cancelled
            .lock()
            .unwrap_or_else(|error| error.into_inner()) = true;
    }
}

impl LiveMail {
    /// Проверяет, что выбор пути или сохранение уже завершены.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_attachment_idle(&self) -> bool {
        self.attachments.saving.is_none()
    }

    /// Создаёт строки вложений для подтверждённого письма и начинает чтение метаданных.
    pub(super) fn sync_reader_attachments(
        &mut self,
        id: Uuid,
        urns: &[String],
        cx: &mut Context<Self>,
    ) {
        let mut seen = HashSet::new();
        let urns = urns
            .iter()
            .filter(|urn| seen.insert((*urn).clone()))
            .cloned()
            .collect::<Vec<_>>();
        if self.attachments.reader_id == Some(id) && self.attachments.reader_urns == urns {
            return;
        }
        self.clear_reader_attachments(cx);
        self.attachments.reader_id = Some(id);
        self.attachments.reader_urns = urns.clone();
        self.reader
            .update(cx, |reader, cx| reader.reset_live_attachments(&urns, cx));
        self.load_reader_attachment_metadata(urns, cx);
    }

    /// Отменяет применение ответов и запись при закрытии исходного письма.
    pub(super) fn clear_reader_attachments(&mut self, cx: &mut Context<Self>) {
        self.attachments.revision = self.attachments.revision.wrapping_add(1);
        self.attachments.reader_id = None;
        self.attachments.reader_urns.clear();
        self.attachments.metadata = None;
        self.attachments.saving = None;
        self.reader
            .update(cx, |reader, cx| reader.reset_live_attachments(&[], cx));
    }

    /// Обрабатывает разрешение метаданных и выбор пути из рабочего читателя.
    pub(super) fn handle_attachment_event(&mut self, event: &ReaderEvent, cx: &mut Context<Self>) {
        match event {
            ReaderEvent::DownloadAttachment(urn) => self.choose_attachment_destination(urn, cx),
            ReaderEvent::ResolveAttachment(urn) => {
                if self.attachments.metadata.is_none() && self.attachments.reader_urns.contains(urn)
                {
                    self.reader.update(cx, |reader, cx| {
                        reader.set_attachment_status(urn, FileStatus::Checking, cx)
                    });
                    self.load_reader_attachment_metadata(vec![urn.clone()], cx);
                }
            }
            _ => {}
        }
    }

    /// Запрашивает только метаданные ссылок, которые ещё относятся к видимому письму.
    fn load_reader_attachment_metadata(&mut self, urns: Vec<String>, cx: &mut Context<Self>) {
        if urns.is_empty() {
            return;
        }
        let revision = self.attachments.revision;
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        self.attachments.metadata = Some(cx.spawn(async move |page, cx| {
            for urn in urns {
                let reference = urn.clone();
                let session = session.clone();
                let file = runtime
                    .request(move |services| async move {
                        services
                            .mail
                            .attachment_metadata(&session.owner, session.generation, &reference)
                            .await
                    })
                    .await
                    .ok()
                    .and_then(Result::ok);
                let current = page
                    .update(cx, |page, cx| {
                        if page.attachments.revision != revision {
                            return false;
                        }
                        page.reader.update(cx, |reader, cx| {
                            reader.apply_live_attachment(&urn, file, cx)
                        });
                        true
                    })
                    .unwrap_or(false);
                if !current {
                    return;
                }
            }
            let _ = page.update(cx, |page, _| {
                if page.attachments.revision == revision {
                    page.attachments.metadata = None;
                }
            });
        }));
    }

    /// Сначала предлагает путь, затем скачивает и сохраняет оригинал под исходным входом.
    fn choose_attachment_destination(&mut self, urn: &str, cx: &mut Context<Self>) {
        if self.attachments.saving.is_some() {
            return;
        }
        let Some(file) = self.reader.read(cx).downloadable_attachment(urn) else {
            return;
        };
        let name = suggested_name(&file.name, self.language.tr("mail.attachments.unnamed"));
        let home = std::env::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let downloads = home.join("Downloads");
        let start = if downloads.is_dir() {
            &downloads
        } else {
            &home
        };
        let picker = cx.prompt_for_new_path(start, Some(&name));
        self.reader.update(cx, |reader, cx| {
            reader.set_attachment_status(urn, FileStatus::Saving, cx)
        });
        let revision = self.attachments.revision;
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        let urn = urn.to_owned();
        let cancelled = Arc::new(Mutex::new(false));
        let stop = cancelled.clone();
        let task = cx.spawn(async move |page, cx| {
            let status = match picker.await {
                Ok(Ok(Some(path))) => {
                    let result = runtime
                        .request(move |services| async move {
                            let Ok(download) = services
                                .mail
                                .download_attachment(&session.owner, session.generation, &file)
                                .await
                            else {
                                return FileStatus::Failed;
                            };
                            tokio::task::spawn_blocking(move || {
                                save_verified(download, &path, &stop)
                            })
                            .await
                            .unwrap_or(FileStatus::Failed)
                        })
                        .await;
                    result.unwrap_or(FileStatus::Failed)
                }
                Ok(Ok(None)) => FileStatus::Ready,
                _ => FileStatus::Failed,
            };
            let _ = page.update(cx, |page, cx| {
                if page.attachments.revision == revision {
                    page.attachments.saving = None;
                    page.reader.update(cx, |reader, cx| {
                        reader.set_attachment_status(&urn, status, cx)
                    });
                }
            });
        });
        self.attachments.saving = Some(SavingAttachment {
            cancelled,
            _task: task,
        });
    }

    /// Заполняет имя и размер вложений, которые уже были сохранены в черновике.
    pub(super) fn sync_compose_attachments(&self, cx: &mut Context<Self>) {
        let Some(incarnation) = self.active_draft_incarnation() else {
            return;
        };
        let urns = self.editor().read(cx).attachment_urns().to_vec();
        if urns.is_empty() {
            return;
        }
        self.editor()
            .update(cx, |editor, cx| editor.checking_attachment_cards(cx));
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        cx.spawn(async move |page, cx| {
            let mut files = Vec::new();
            for urn in urns {
                let session = session.clone();
                if let Ok(Ok(file)) = runtime
                    .request(move |services| async move {
                        services
                            .mail
                            .attachment_metadata(&session.owner, session.generation, &urn)
                            .await
                    })
                    .await
                {
                    files.push(file);
                }
                if !page
                    .update(cx, |page, _| {
                        page.active_draft_incarnation() == Some(incarnation)
                    })
                    .unwrap_or(false)
                {
                    return;
                }
            }
            let _ = page.update(cx, |page, cx| {
                page.editor()
                    .update(cx, |editor, cx| editor.apply_attachment_cards(files, cx));
            });
        })
        .detach();
    }

    /// Открывает выбор файлов и добавляет в текущий черновик только принятые ссылки.
    pub(super) fn choose_compose_attachments(&self, cx: &mut Context<Self>) {
        let Some(incarnation) = self
            .active_draft_incarnation()
            .filter(|id| self.active_draft_is_editable(*id))
        else {
            return;
        };
        if self.editor().read(cx).attachment_upload_busy() {
            return;
        }
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(self.language.tr("mail.attachments.choose").into()),
        });
        self.editor()
            .update(cx, |editor, cx| editor.begin_attachment_upload(cx));
        cx.spawn(async move |page, cx| {
            let result = picker.await;
            let _ = page.update(cx, |page, cx| {
                if page.active_draft_incarnation() != Some(incarnation) {
                    return;
                }
                if let Ok(Ok(Some(paths))) = result {
                    page.upload_selected_attachments(incarnation, paths, cx);
                } else {
                    page.editor().update(cx, |editor, cx| {
                        if !matches!(result, Ok(Ok(None))) {
                            editor.attachment_problem(String::new(), AttachmentProblem::Picker, cx);
                        }
                        editor.finish_attachment_upload(cx);
                    });
                }
            });
        })
        .detach();
    }

    /// Передаёт результаты системного выбора в реальную очередь по одному файлу.
    fn upload_selected_attachments(
        &self,
        incarnation: Uuid,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let runtime = self.runtime.clone();
        let session = self.session.clone();
        cx.spawn(async move |page, cx| {
            for path in paths {
                let (name, contents) = cx
                    .background_executor()
                    .spawn(async move { read_selected(&path) })
                    .await;
                if !page
                    .update(cx, |page, _| page.active_draft_is_editable(incarnation))
                    .unwrap_or(false)
                {
                    break;
                }
                let result = match contents {
                    Ok(bytes) => upload_file(&runtime, &session, name.clone(), bytes).await,
                    Err(problem) => Err(problem),
                };
                let current = page
                    .update(cx, |page, cx| {
                        if !page.active_draft_is_editable(incarnation) {
                            return false;
                        }
                        page.editor().update(cx, |editor, cx| match result {
                            Ok(file) => editor.attach_uploaded(file, cx),
                            Err(problem) => editor.attachment_problem(name, problem, cx),
                        });
                        true
                    })
                    .unwrap_or(false);
                if !current {
                    break;
                }
            }
            let _ = page.update(cx, |page, cx| {
                if page.active_draft_incarnation() == Some(incarnation) {
                    page.editor()
                        .update(cx, |editor, cx| editor.finish_attachment_upload(cx));
                }
            });
        })
        .detach();
    }

    /// Подаёт результат выбора пути, которого не предоставляет тестовая платформа GPUI.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn tested_selected_attachments(
        &self,
        paths: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let incarnation = self.active_draft_incarnation().expect("открыт редактор");
        assert!(self.active_draft_is_editable(incarnation));
        self.editor()
            .update(cx, |editor, cx| editor.begin_attachment_upload(cx));
        self.upload_selected_attachments(incarnation, paths, cx);
    }

    /// Убирает ссылку из черновика, сохраняя другие ссылки на этот файл.
    pub(super) fn remove_compose_attachment(&self, urn: &str, cx: &mut Context<Self>) {
        if !self
            .active_draft_incarnation()
            .is_some_and(|id| self.active_draft_is_editable(id))
        {
            return;
        }
        self.editor().update(cx, |editor, cx| {
            let urns = editor
                .attachment_urns()
                .iter()
                .filter(|id| *id != urn)
                .cloned()
                .collect();
            editor.set_attachment_urns(urns, cx);
        });
    }
}

/// Читает только выбранный обычный файл и ограничивает размер даже при росте файла.
fn read_selected(path: &Path) -> (String, Result<Vec<u8>, AttachmentProblem>) {
    let Some(name) = path
        .file_name()
        .and_then(|name| name.to_str())
        .map(str::to_owned)
    else {
        return (String::new(), Err(AttachmentProblem::Read));
    };
    let result = (|| {
        let file = File::open(path).map_err(|_| AttachmentProblem::Read)?;
        let metadata = file.metadata().map_err(|_| AttachmentProblem::Read)?;
        if !metadata.is_file() {
            return Err(AttachmentProblem::Read);
        }
        if metadata.len() > MAX_MAIL_ATTACHMENT_BYTES as u64 {
            return Err(AttachmentProblem::TooLarge);
        }
        let mut bytes = Vec::new();
        file.take(MAX_MAIL_ATTACHMENT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| AttachmentProblem::Read)?;
        if bytes.len() > MAX_MAIL_ATTACHMENT_BYTES {
            return Err(AttachmentProblem::TooLarge);
        }
        Ok(bytes)
    })();
    (name, result)
}

/// Получает подтверждённую ссылку. Потеря квитанции не запускает повторный POST.
async fn upload_file(
    runtime: &RuntimeClient,
    session: &AccountSession,
    name: String,
    bytes: Vec<u8>,
) -> Result<MailAttachment, AttachmentProblem> {
    let session = session.clone();
    match runtime
        .request(move |services| async move {
            services
                .mail
                .upload_attachment(&session.owner, session.generation, name, bytes)
                .await
        })
        .await
    {
        Ok(Ok(file)) => Ok(file),
        Ok(Err(MailError::UnknownWrite)) => Err(AttachmentProblem::Unknown),
        _ => Err(AttachmentProblem::Upload),
    }
}

/// Очищает предлагаемое имя для системного диалога, включая зарезервированные имена Windows.
fn suggested_name(name: &str, fallback: &str) -> String {
    let safe = name
        .chars()
        .filter(|letter| !letter.is_control())
        .map(|letter| {
            if matches!(letter, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                letter
            }
        })
        .take(100)
        .collect::<String>();
    let safe = safe.trim_matches([' ', '.']);
    if safe.is_empty() {
        return fallback.to_owned();
    }
    let stem = safe
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    if matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            matches!(suffix.as_bytes(), [b'0'..=b'9']) || matches!(suffix, "¹" | "²" | "³")
        })
    {
        return format!("_{safe}");
    }
    safe.to_owned()
}

/// Публикует уже проверенные байты без перезаписи и при действующем входе.
fn save_verified(
    download: MailAttachmentDownload,
    path: &Path,
    cancelled: &Mutex<bool>,
) -> FileStatus {
    let Some(directory) = path
        .parent()
        .filter(|_| path.is_absolute() && path.file_name().is_some())
    else {
        return FileStatus::Failed;
    };
    let Ok(mut pending) = tempfile::NamedTempFile::new_in(directory) else {
        return FileStatus::Failed;
    };
    if pending
        .write_all(download.bytes())
        .and_then(|_| pending.flush())
        .is_err()
    {
        return FileStatus::Failed;
    }
    let stopped = cancelled.lock().unwrap_or_else(|error| error.into_inner());
    if *stopped {
        return FileStatus::Failed;
    }
    match download.with_valid_access(|| pending.persist_noclobber(path)) {
        Ok(Ok(_)) => FileStatus::Saved,
        Ok(Err(error)) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            FileStatus::Occupied
        }
        _ => FileStatus::Failed,
    }
}

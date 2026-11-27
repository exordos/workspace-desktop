//! Подключает модель и запись к кнопке композера.
//! Сначала описаны состояния и действия, затем идут диалог и волновая дорожка.

use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Instant,
};

mod waveform;
use self::waveform::Waveform;

use futures::{StreamExt, channel::mpsc};
use gpui::{
    Context, Entity, FocusHandle, Focusable, IntoElement, Render, SharedString, Stateful, Window,
    div, prelude::*, px, rgb, svg,
};
use uuid::Uuid;

use crate::gpui_client::{
    dictation::{
        self, DownloadProgress, ModelError, ModelStatus, RecognitionError, RecognitionEvent,
        RecognitionSession,
    },
    preferences::{Language, Preferences},
    right_panel::RightPanel,
    ui::{Button, ButtonAppearance, Icon, Palette, TextRole, dialog_card, label, popup},
};

use super::{Composer, SEND_SIZE, composer_field_palette};
use crate::gpui_client::ui::CONTROL_BORDER;

const MODEL_DISPLAY_SIZE: &str = "181 MiB";

/// Текущее состояние локальной диктовки и кольцевого буфера уровней микрофона.
#[derive(Default)]
pub(super) struct DictationState {
    phase: Phase,                             // Текущий этап загрузки или записи.
    waveform: Waveform,                       // Последние уровни микрофона для волновой дорожки.
    transcript_expanded: bool, // Истина показывает редактор над дорожкой текущей записи.
    session: Option<RecognitionSession>, // Активная запись, если микрофон открыт.
    cancel_download: Option<Arc<AtomicBool>>, // Флаг остановки фоновой загрузки.
    received: u64,             // Полученные байты модели.
    total: Option<u64>,        // Полный размер модели, если сервер его сообщил.
    error_key: Option<&'static str>, // Ключ локализованного объяснения последней ошибки.
    download_id: Option<Uuid>, // Отсекает события загрузки после отмены или повтора.
    #[cfg(all(test, feature = "gpui-test"))]
    use_fake_session: bool, // UI-тесты не должны открывать реальный системный микрофон.
}

/// Этапы загрузки, записи и ожидания завершения модели.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Idle, // Модель готова либо запись не запущена.
    Downloading,     // Пользователь подтвердил загрузку.
    Starting(Uuid),  // Микрофон и модель ещё готовятся, но сессию уже можно отменить.
    Recording(Uuid), // Запись с идентификатором, который фильтрует старые события.
    Stopping(Uuid),  // Ожидание последнего снимка распознавания.
    Failed,          // Нужно показать повторный запуск или загрузку.
}

/// События фоновой загрузки, передаваемые обратно в главное окно.
enum DownloadEvent {
    Progress {
        request_id: Uuid,
        progress: DownloadProgress,
    }, // Получен блок текущей загрузки.
    Finished {
        request_id: Uuid,
        result: Result<std::path::PathBuf, ModelError>,
    }, // Текущая загрузка завершилась.
}

impl DictationState {
    /// Включает fake-захват только для проверки пользовательского действия в UI-тесте.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn use_fake_session_for_test(&mut self) {
        self.use_fake_session = true;
    }

    /// Сообщает UI-тесту, что нажатие кнопки действительно включило запись.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn is_recording_for_test(&self) -> bool {
        matches!(self.phase, Phase::Recording(_))
    }

    /// Сообщает тесту, что кнопка нажата, но микрофон ещё готовится.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn is_starting_for_test(&self) -> bool {
        matches!(self.phase, Phase::Starting(_))
    }

    /// Ставит UI-тест в фазу подготовки без открытия системного микрофона.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn prepare_starting_for_test(
        &mut self,
        editor: &Entity<super::Editor>,
        cx: &mut Context<Composer>,
    ) -> Uuid {
        let session_id = Uuid::new_v4();
        let started = editor.update(cx, |editor, cx| editor.begin_dictation(session_id, cx));
        assert!(started);
        self.phase = Phase::Starting(session_id);
        session_id
    }

    /// Сообщает UI-тесту, разрешено ли уже показывать waveform.
    #[cfg(test)]
    pub(super) fn has_waveform_for_test(&self) -> bool {
        self.shows_waveform()
    }

    /// Принимает событие только пока совпадает текущая активная загрузка.
    fn accepts_download_event(&self, request_id: Uuid) -> bool {
        self.download_id == Some(request_id) && matches!(self.phase, Phase::Downloading)
    }

    /// Проверяет, что событие относится к текущей подготовке или записи.
    fn accepts_recognition_event(&self, session_id: Uuid) -> bool {
        matches!(
            self.phase,
            Phase::Starting(id) | Phase::Recording(id) | Phase::Stopping(id) if id == session_id
        )
    }

    /// Переводит подготовку в запись только после подтверждения запуска микрофона.
    fn mark_listening(&mut self, session_id: Uuid) -> bool {
        if self.phase == Phase::Starting(session_id) {
            self.phase = Phase::Recording(session_id);
            self.transcript_expanded = false;
            true
        } else {
            false
        }
    }

    /// Возвращает ключ подписи, соответствующий текущему действию кнопки.
    fn button_label_key(&self) -> &'static str {
        match self.phase {
            Phase::Starting(_) => "desktop.messenger.composer.dictationStarting",
            Phase::Downloading => "desktop.messenger.composer.dictationDownloading",
            Phase::Recording(_) | Phase::Stopping(_) => "desktop.messenger.composer.dictationStop",
            Phase::Idle | Phase::Failed => "desktop.messenger.composer.dictationStart",
        }
    }

    /// Завершает неудачный запуск worker и оставляет перевод для повтора.
    fn mark_download_thread_failed(&mut self) {
        self.download_id = None;
        self.phase = Phase::Failed;
        self.error_key = Some("desktop.messenger.composer.dictationDownloadFailed");
    }

    /// Сообщает, можно ли заменить редактор короткой строкой записи.
    pub(super) fn is_compact(&self) -> bool {
        self.shows_waveform() && !self.transcript_expanded
    }

    /// Сообщает, что текущая сессия раскрыта по действию пользователя.
    pub(super) fn transcript_expanded(&self) -> bool {
        self.shows_waveform() && self.transcript_expanded
    }

    /// Не позволяет Enter или кнопке отправки отправить промежуточный текст распознавания.
    pub(super) fn blocks_submission(&self) -> bool {
        matches!(
            self.phase,
            Phase::Starting(_) | Phase::Recording(_) | Phase::Stopping(_)
        )
    }

    /// Переключает вид текущей записи и сообщает, нужно ли перевести фокус.
    fn toggle_transcript(&mut self) -> bool {
        let (Phase::Recording(session_id) | Phase::Stopping(session_id)) = self.phase else {
            return false;
        };
        self.transcript_expanded = !self.transcript_expanded;
        tracing::debug!(event = "dictation_transcript_toggled", session_id = %session_id, expanded = self.transcript_expanded);
        true
    }

    /// Показывает дорожку после запуска микрофона и до получения последнего текста.
    fn shows_waveform(&self) -> bool {
        matches!(self.phase, Phase::Recording(_) | Phase::Stopping(_))
    }

    /// Рисует волновую дорожку в текущем стиле анимации.
    pub(super) fn waveform_element(&self, animate: bool) -> Option<gpui::AnyElement> {
        self.shows_waveform()
            .then(|| self.waveform.element(animate).into_any_element())
    }

    /// Показывает кнопку микрофона и запускает подтверждение, загрузку или запись.
    pub(super) fn button(
        &self,
        panel: Option<Entity<RightPanel>>,
        palette: Palette,
        language: Language,
        focus: Option<FocusHandle>,
        cx: &mut Context<Composer>,
    ) -> Stateful<gpui::Div> {
        let status = dictation::model_status(cx);
        let (icon, color, disabled) = match self.phase {
            Phase::Downloading => (Icon::Pending, palette.accent, false),
            Phase::Starting(_) | Phase::Recording(_) | Phase::Stopping(_) => (
                Icon::Stop,
                palette.danger,
                matches!(self.phase, Phase::Stopping(_)),
            ),
            _ => (
                Icon::Microphone,
                if matches!(status, ModelStatus::Ready(_)) {
                    palette.text_secondary
                } else {
                    palette.text_muted
                },
                false,
            ),
        };
        let title = language.tr(self.button_label_key());
        let title: SharedString = if matches!(self.phase, Phase::Downloading)
            && let Some(total) = self.total.filter(|total| *total > 0)
        {
            let percent = (self.received.saturating_mul(100) / total)
                .min(100)
                .to_string();
            language
                .tr_with(
                    "desktop.messenger.composer.dictationDownloadingProgress",
                    &[("progress", &percent)],
                )
                .into()
        } else {
            title.into()
        };
        let tooltip_text = title.clone();
        let target = cx.entity().downgrade();
        let panel_target = panel.clone();
        let icon_element = if icon == Icon::Microphone {
            // У точного вектора Figma собственный размер 18×20; сохраняем его пропорции.
            svg()
                .path(icon.path())
                .w(px(18.))
                .h(px(20.))
                .flex_none()
                .text_color(rgb(0xffffff))
                .into_any_element()
        } else {
            icon.element(px(20.), color).into_any_element()
        };
        let mut button = Button::new("composer-dictation-toggle", "");
        button.appearance = ButtonAppearance::Neutral;
        button.disabled = disabled;
        button
            .render(palette, focus.as_ref(), move |window, app| {
                let target = target.clone();
                let panel_target = panel_target.clone();
                // Обработчик кнопки может идти из layout/event update. Переносим update на следующий GPUI task.
                window
                    .spawn(app, async move |cx| {
                        let _ = cx.update(|window, app| {
                            let _ = target.update(app, |composer, cx| {
                                composer.dictation.toggle(
                                    composer.address.clone(),
                                    composer.editor.clone(),
                                    panel_target,
                                    window,
                                    cx,
                                );
                            });
                        });
                    })
                    .detach();
            })
            .size(px(40.))
            .p(px(0.))
            .bg(rgb(0x4b4b4b))
            .child(icon_element)
            .debug_selector(|| "composer-dictation-toggle".into())
            .tooltip(move |_, app| popup::tooltip(palette, tooltip_text.clone(), app))
    }

    /// Запрашивает подтверждение только для отсутствующей или повреждённой модели.
    fn toggle(
        &mut self,
        address: crate::gpui_client::contracts::ConversationAddress,
        editor: Entity<super::Editor>,
        panel: Option<Entity<RightPanel>>,
        window: &mut Window,
        cx: &mut Context<Composer>,
    ) {
        match self.phase {
            Phase::Starting(session_id) => {
                if let Some(session) = &self.session {
                    session.cancel();
                }
                let _ = editor.update(cx, |editor, cx| {
                    editor.cancel_dictation(session_id, true, cx)
                });
                self.session = None;
                self.phase = Phase::Idle;
                self.waveform.clear();
                tracing::info!(event = "dictation_start_cancelled", session_id = %session_id);
            }
            Phase::Recording(session_id) => {
                if let Some(session) = &self.session {
                    session.stop();
                    self.phase = Phase::Stopping(session_id);
                    self.waveform.freeze(Instant::now());
                    tracing::info!(event = "dictation_stop_requested", session_id = %session_id);
                }
            }
            Phase::Downloading => {
                if let Some(cancel) = &self.cancel_download {
                    cancel.store(true, Ordering::Relaxed);
                    tracing::info!(event = "dictation_download_cancelled");
                }
                self.download_id = None;
                self.phase = Phase::Failed;
                self.cancel_download = None;
            }
            Phase::Stopping(_) => {}
            _ => match dictation::model_status(cx) {
                ModelStatus::Ready(_) => self.start_recording(editor, window, cx),
                ModelStatus::Missing | ModelStatus::Invalid => {
                    self.open_confirmation(editor, address, panel, window, cx)
                }
            },
        }
        cx.notify();
    }

    /// Показывает подтверждение в общем хосте модальных окон разговора.
    fn open_confirmation(
        &mut self,
        editor: Entity<super::Editor>,
        address: crate::gpui_client::contracts::ConversationAddress,
        panel: Option<Entity<RightPanel>>,
        window: &mut Window,
        cx: &mut Context<Composer>,
    ) {
        let Some(panel) = panel else {
            tracing::warn!(event = "dictation_confirmation_unavailable");
            self.phase = Phase::Failed;
            return;
        };
        let opener = editor.read(cx).focus_handle(cx);
        let composer = cx.entity().downgrade();
        let panel_weak = panel.downgrade();
        let opened = panel.update(cx, |panel, cx| {
            panel.open_conversation_modal(&address, opener, window, cx, |region, cx| {
                cx.new(|_| DictationConfirm {
                    region,
                    composer: composer.clone(),
                    panel: panel_weak.clone(),
                })
            })
        });
        tracing::info!(
            event = if opened {
                "dictation_confirmation_opened"
            } else {
                "dictation_confirmation_rejected"
            }
        );
    }

    /// Запускает модель изолированным системным потоком и пересылает прогресс в GPUI.
    fn start_download(
        &mut self,
        panel: Option<Entity<RightPanel>>,
        window: &mut Window,
        cx: &mut Context<Composer>,
    ) {
        if matches!(self.phase, Phase::Downloading) {
            return;
        }
        let store = dictation::model_store(cx);
        let cancelled = Arc::new(AtomicBool::new(false));
        self.cancel_download = Some(cancelled.clone());
        self.received = 0;
        self.total = None;
        self.error_key = None;
        self.phase = Phase::Downloading;
        let request_id = Uuid::new_v4();
        self.download_id = Some(request_id);
        let (sender, mut receiver) = mpsc::unbounded::<DownloadEvent>();
        let progress_sender = sender.clone();
        let result_sender = sender.clone();
        let thread_result = std::thread::Builder::new()
            .name("workspace-dictation-download".into())
            .spawn(move || {
                let result = store.download(&cancelled, |progress| {
                    let _ = progress_sender.unbounded_send(DownloadEvent::Progress {
                        request_id,
                        progress,
                    });
                });
                let _ =
                    result_sender.unbounded_send(DownloadEvent::Finished { request_id, result });
            });
        if let Err(error) = thread_result {
            self.mark_download_thread_failed();
            tracing::warn!(event = "dictation_download_thread_failed", reason = %error);
            if let Some(panel) = panel {
                panel.update(cx, |panel, cx| panel.close_modal(window, cx));
            }
            cx.notify();
            return;
        }
        tracing::info!(event = "dictation_download_started");
        let entity = cx.entity().downgrade();
        window.spawn(cx, async move |cx| {
            while let Some(event) = receiver.next().await {
                let _ = cx.update(|window, app| {
                    let _ = entity.update(app, |composer, app| {
                        let request_id = match &event {
                            DownloadEvent::Progress { request_id, .. }
                            | DownloadEvent::Finished { request_id, .. } => *request_id,
                        };
                        if !composer.dictation.accepts_download_event(request_id) {
                            return;
                        }
                        match event {
                            DownloadEvent::Progress { progress, .. } => {
                                composer.dictation.received = progress.received_bytes;
                                composer.dictation.total = progress.total_bytes;
                                tracing::debug!(event = "dictation_download_progress", received_bytes = progress.received_bytes, total_bytes = ?progress.total_bytes);
                            }
                            DownloadEvent::Finished { result: Ok(path), .. } => {
                                composer.dictation.download_id = None;
                                let status = dictation::refresh_model_status(app);
                                tracing::info!(event = "dictation_download_completed", model_ready = matches!(status, ModelStatus::Ready(_)));
                                if matches!(status, ModelStatus::Ready(_)) {
                                    composer.dictation.phase = Phase::Idle;
                                    let editor = composer.editor.clone();
                                    composer.dictation.start_recording(editor, window, app);
                                } else {
                                    composer.dictation.phase = Phase::Failed;
                                }
                                let _ = path;
                            }
                            DownloadEvent::Finished { result: Err(error), .. } => {
                                composer.dictation.download_id = None;
                                tracing::warn!(event = "dictation_download_failed", reason = ?error);
                                composer.dictation.phase = Phase::Failed;
                                composer.dictation.error_key = Some("desktop.messenger.composer.dictationDownloadFailed");
                            }
                        }
                        app.notify();
                    });
                    window.refresh();
                });
            }
        }).detach();
        if let Some(panel) = panel {
            panel.update(cx, |panel, cx| panel.close_modal(window, cx));
        }
        cx.notify();
    }

    /// Открывает распознавание и принимает его асинхронные снимки.
    fn start_recording(
        &mut self,
        editor: Entity<super::Editor>,
        window: &Window,
        cx: &mut Context<Composer>,
    ) {
        if !matches!(self.phase, Phase::Idle | Phase::Failed) {
            return;
        }
        let session_id = Uuid::new_v4();
        self.error_key = None;
        let started = editor.update(cx, |editor, cx| editor.begin_dictation(session_id, cx));
        if !started {
            return;
        }
        #[cfg(all(test, feature = "gpui-test"))]
        let started_session = if self.use_fake_session {
            RecognitionSession::start_fake_for_ui_test(session_id)
        } else {
            RecognitionSession::start(dictation::model_store(cx), session_id)
        };
        #[cfg(not(all(test, feature = "gpui-test")))]
        let started_session = RecognitionSession::start(dictation::model_store(cx), session_id);
        match started_session {
            Ok((session, mut events)) => {
                self.session = Some(session);
                self.phase = Phase::Starting(session_id);
                self.waveform.clear();
                tracing::info!(event = "dictation_starting", session_id = %session_id);
                cx.spawn_in(window, async move |composer, cx| {
                    while let Some(event) = events.next().await {
                        let updated = cx.update(|window, app| {
                            composer.update(app, |composer, cx| {
                                let editor = composer.editor.clone();
                                let previous_focus = composer.editor_focus(cx);
                                let is_level = matches!(event, RecognitionEvent::Level(_));
                                composer
                                    .dictation
                                    .handle_recognition_event(session_id, event, editor, cx);
                                let focus = composer.editor_focus(cx);
                                let disclosure_removed = !composer.dictation.shows_waveform()
                                    && composer.dictation_disclosure_focus.is_focused(window);
                                if disclosure_removed
                                    || (focus != previous_focus
                                        && previous_focus.is_focused(window))
                                {
                                    window.focus(&focus);
                                }
                                if !is_level || Preferences::animations_enabled(cx) {
                                    cx.notify();
                                }
                            })
                        });
                        if !matches!(updated, Ok(Ok(()))) {
                            break;
                        }
                    }
                })
                .detach();
            }
            Err(error) => {
                tracing::warn!(event = "dictation_recording_start_failed", reason = %error);
                let _ = editor.update(cx, |editor, cx| {
                    editor.cancel_dictation(session_id, true, cx)
                });
                self.phase = Phase::Failed;
                self.error_key = Some("desktop.messenger.composer.dictationStartFailed");
            }
        }
    }

    /// Применяет только события текущей записи и завершает её без отправки сообщения.
    fn handle_recognition_event(
        &mut self,
        session_id: Uuid,
        event: RecognitionEvent,
        editor: Entity<super::Editor>,
        cx: &mut Context<Composer>,
    ) {
        if !self.accepts_recognition_event(session_id) {
            return;
        }
        match event {
            RecognitionEvent::Listening => {
                if self.mark_listening(session_id) {
                    tracing::info!(event = "dictation_recording_started", session_id = %session_id);
                }
            }
            RecognitionEvent::Level(level) if matches!(self.phase, Phase::Recording(_)) => {
                self.waveform.push(level);
            }
            RecognitionEvent::Level(_) => {}
            RecognitionEvent::Snapshot(snapshot) if snapshot.session_id == session_id => {
                let _ = editor.update(cx, |editor, cx| {
                    editor.apply_dictation_snapshot(
                        session_id,
                        snapshot.revision,
                        &snapshot.text,
                        cx,
                    )
                });
            }
            RecognitionEvent::Snapshot(_) => {}
            RecognitionEvent::Stopped => {
                if self.phase == Phase::Starting(session_id) {
                    let _ = editor.update(cx, |editor, cx| {
                        editor.cancel_dictation(session_id, true, cx)
                    });
                } else {
                    editor.update(cx, |editor, cx| {
                        editor.finish_dictation(session_id, cx);
                    });
                }
                self.session = None;
                self.phase = Phase::Idle;
                self.transcript_expanded = false;
                self.error_key = None;
                self.waveform.clear();
                tracing::info!(event = "dictation_recording_stopped", session_id = %session_id);
            }
            RecognitionEvent::Failed(error) => {
                if self.phase == Phase::Starting(session_id) {
                    let _ = editor.update(cx, |editor, cx| {
                        editor.cancel_dictation(session_id, true, cx)
                    });
                } else {
                    editor.update(cx, |editor, cx| {
                        editor.finish_dictation(session_id, cx);
                    });
                }
                self.session = None;
                self.phase = Phase::Failed;
                self.transcript_expanded = false;
                self.error_key = Some(match error {
                    RecognitionError::ModelUnavailable | RecognitionError::ModelLoad => {
                        "desktop.messenger.composer.dictationModelUnavailable"
                    }
                    RecognitionError::MicrophonePermissionDenied => {
                        "desktop.messenger.composer.dictationMicrophonePermission"
                    }
                    RecognitionError::MicrophoneUnavailable
                    | RecognitionError::MicrophoneFailed => {
                        "desktop.messenger.composer.dictationMicrophoneUnavailable"
                    }
                    RecognitionError::Transcription => {
                        "desktop.messenger.composer.dictationRecognitionFailed"
                    }
                });
                self.waveform.clear();
                tracing::warn!(event = "dictation_recognition_failed", session_id = %session_id, reason = ?error);
            }
        }
    }

    /// Отменяет незавершённый хвост и оставляет последний показанный текст перед ручной правкой.
    pub(super) fn editor_changed(&mut self) {
        if let Some(session) = &self.session {
            let (Phase::Starting(session_id) | Phase::Recording(session_id)) = self.phase else {
                return;
            };
            session.cancel();
            self.session = None;
            self.phase = Phase::Idle;
            self.transcript_expanded = false;
            self.waveform.clear();
            // Ручной ввод уже изменил документ; забываем сессию, не восстанавливая старый выбор.
            // Editor завершает её синхронно при обработке DictationEdited.
            tracing::info!(event = "dictation_stopped_for_manual_edit", session_id = %session_id);
        }
    }

    /// Показывает локализованную причину последнего отказа рядом с кнопкой микрофона.
    pub(super) fn error(
        &self,
        palette: Palette,
        language: Language,
    ) -> Option<impl IntoElement + 'static> {
        self.error_key.map(|key| {
            label(palette, TextRole::Caption, language.tr(key))
                .text_color(palette.danger)
                .debug_selector(|| "composer-dictation-error".into())
        })
    }
}

impl Composer {
    /// Рисует дорожку, по нажатию на которую редактор раскрывается или сворачивается.
    pub(super) fn dictation_disclosure(
        &self,
        palette: Palette,
        locale: Language,
        waveform: gpui::AnyElement,
        cx: &Context<Self>,
    ) -> Stateful<gpui::Div> {
        let target = cx.entity().downgrade();
        let expanded = self.dictation.transcript_expanded();
        let (id, title, icon) = if expanded {
            (
                "composer-dictation-collapse",
                "desktop.messenger.composer.dictationHideTranscript",
                Icon::ChevronDown,
            )
        } else {
            (
                "composer-dictation-expand",
                "desktop.messenger.composer.dictationShowTranscript",
                Icon::ChevronUp,
            )
        };
        let title = locale.tr(title);
        let mut field_palette = composer_field_palette(palette);
        field_palette.card_hover = rgb(0x28282a).into();
        let mut button = Button::new(id, "");
        button.appearance = ButtonAppearance::Ghost;
        button
            .render(
                field_palette,
                Some(&self.dictation_disclosure_focus),
                move |window, app| {
                    let _ = target.update(app, |composer, cx| {
                        if composer.dictation.toggle_transcript() {
                            window.focus(&composer.editor_focus(cx));
                            cx.notify();
                        }
                    });
                },
            )
            .h(if expanded {
                SEND_SIZE
            } else {
                SEND_SIZE - CONTROL_BORDER - CONTROL_BORDER
            })
            .w_full()
            .min_w_0()
            .px(px(4.))
            .child(div().flex_1().min_w_0().child(waveform))
            .child(icon.element(px(16.), rgb(0x9a9a9c).into()).flex_none())
            .tooltip(move |_, app| popup::tooltip(palette, title.into(), app))
            .debug_selector(move || id.into())
    }

    /// Подменяет запуск записи на fake-захват только внутри UI-теста.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn use_fake_dictation_for_test(&mut self) {
        self.dictation.use_fake_session_for_test();
    }

    /// Сообщает тесту, что нажатие кнопки перевело композер в состояние записи.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn is_dictation_recording_for_test(&self) -> bool {
        self.dictation.is_recording_for_test()
    }

    /// Сообщает тесту, что запись или обработка последнего снимка ещё идёт.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn is_dictation_active_for_test(&self) -> bool {
        self.dictation.blocks_submission()
    }

    /// Показывает тесту, что модель или микрофон ещё запускаются.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn is_dictation_starting_for_test(&self) -> bool {
        self.dictation.is_starting_for_test()
    }

    /// Ставит композер в фазу подготовки без открытия настоящего микрофона.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn prepare_dictation_starting_for_test(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        self.dictation.prepare_starting_for_test(&self.editor, cx);
    }
}

/// Диалог, который объясняет размер локальной модели до начала загрузки.
struct DictationConfirm {
    region: FocusHandle, // Фокус внутри общего RightPanel modal host.
    composer: gpui::WeakEntity<Composer>, // Композер, который запросил подтверждение.
    panel: gpui::WeakEntity<RightPanel>, // Хост, закрывающий диалог и восстанавливающий фокус.
}

impl Render for DictationConfirm {
    /// Рисует локальное подтверждение без отправки текста или записи звука.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::for_window(window, cx);
        let language = self
            .composer
            .upgrade()
            .map(|composer| composer.read(cx).language(cx))
            .unwrap_or_default();
        let composer = self.composer.clone();
        let panel = self.panel.clone();
        let mut cancel_button = Button::new(
            "dictation-model-cancel",
            language.tr("desktop.messenger.composer.dictationCancel"),
        );
        cancel_button.appearance = ButtonAppearance::Neutral;
        let cancel = cancel_button.render(palette, None, move |window, app| {
            if let Some(panel) = panel.upgrade() {
                panel.update(app, |panel, cx| panel.close_modal(window, cx));
            }
            tracing::info!(event = "dictation_confirmation_cancelled");
        });
        let panel = self.panel.clone();
        let accept_composer = composer.clone();
        let mut confirm_button = Button::new(
            "dictation-model-download",
            language.tr("desktop.messenger.composer.dictationDownload"),
        );
        confirm_button.appearance = ButtonAppearance::Primary;
        let confirm = confirm_button.render(palette, None, move |window, app| {
            if let Some(composer) = accept_composer.upgrade() {
                let panel = panel.upgrade();
                composer.update(app, |composer, cx| {
                    composer.dictation.start_download(panel, window, cx)
                });
            }
        });
        let body = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(label(
                palette,
                TextRole::Body,
                language.tr("desktop.messenger.composer.dictationConfirmBody"),
            ))
            .child(label(
                palette,
                TextRole::Caption,
                format!(
                    "{} {MODEL_DISPLAY_SIZE}",
                    language.tr("desktop.messenger.composer.dictationModelSize")
                ),
            ));
        dialog_card(
            "dictation-model-confirmation",
            language.tr("desktop.messenger.composer.dictationConfirmTitle"),
            body,
            div().flex().gap(px(8.)).child(cancel).child(confirm),
            palette,
            window,
        )
        .track_focus(&self.region)
    }
}

#[cfg(test)]
mod tests {
    use super::{DictationState, Phase};
    use uuid::Uuid;

    /// Отменённый запрос больше не может менять видимый прогресс.
    #[test]
    fn ignores_download_events_after_cancel() {
        let request_id = Uuid::new_v4();
        let state = DictationState {
            phase: Phase::Failed,
            ..DictationState::default()
        };

        assert!(!state.accepts_download_event(request_id));
    }

    /// До Listening запись лишь готовится; после события микрофона открывается waveform.
    #[test]
    fn start_transitions_to_recording_only_after_listening() {
        let session_id = Uuid::new_v4();
        let mut state = DictationState {
            phase: Phase::Starting(session_id),
            ..DictationState::default()
        };

        assert_eq!(
            state.button_label_key(),
            "desktop.messenger.composer.dictationStarting"
        );
        assert!(!state.has_waveform_for_test());
        assert!(state.accepts_recognition_event(session_id));
        assert!(state.mark_listening(session_id));
        assert_eq!(
            state.button_label_key(),
            "desktop.messenger.composer.dictationStop"
        );
        assert!(state.has_waveform_for_test());
        assert!(!state.accepts_recognition_event(Uuid::new_v4()));
    }

    /// После отмены подготовки позднее событие не может активировать waveform.
    #[test]
    fn start_cancel_ignores_late_recognition_events() {
        let session_id = Uuid::new_v4();
        let mut state = DictationState {
            phase: Phase::Starting(session_id),
            ..DictationState::default()
        };
        state.phase = Phase::Idle;

        assert!(!state.accepts_recognition_event(session_id));
        assert!(!state.has_waveform_for_test());
    }

    /// Компактная строка появляется после Listening, а раскрытие не меняет фазу записи.
    #[test]
    fn compact_transcript_expands_without_changing_recording_phase() {
        let session_id = Uuid::new_v4();
        let mut state = DictationState {
            phase: Phase::Starting(session_id),
            ..DictationState::default()
        };

        assert!(!state.is_compact());
        assert!(state.mark_listening(session_id));
        assert!(state.is_compact());
        assert!(state.toggle_transcript());
        assert!(!state.is_compact());
        assert!(matches!(state.phase, Phase::Recording(id) if id == session_id));
        assert!(state.toggle_transcript());
        assert!(state.is_compact());
    }

    /// Повтор принимает события нового запроса и игнорирует поздние события прошлого.
    #[test]
    fn retry_accepts_only_current_download_generation() {
        let old_request = Uuid::new_v4();
        let current_request = Uuid::new_v4();
        let state = DictationState {
            phase: Phase::Downloading,
            download_id: Some(current_request),
            ..DictationState::default()
        };

        assert!(!state.accepts_download_event(old_request));
        assert!(state.accepts_download_event(current_request));
    }

    /// Ошибка старта рабочего потока переводит кнопку в доступное для повтора состояние.
    #[test]
    fn worker_spawn_failure_sets_retry_error() {
        let mut state = DictationState {
            phase: Phase::Downloading,
            download_id: Some(Uuid::new_v4()),
            ..DictationState::default()
        };

        state.mark_download_thread_failed();

        assert!(matches!(state.phase, Phase::Failed));
        assert_eq!(
            state.error_key,
            Some("desktop.messenger.composer.dictationDownloadFailed")
        );
        assert!(state.download_id.is_none());
    }
}

//! Подключает модель и запись к кнопке композера.
//! Сначала описаны состояния и действия, затем идут диалог и волновая дорожка.

use std::{
    collections::HashSet,
    sync::{Arc, atomic::AtomicBool},
    time::Instant,
};

mod waveform;
use self::waveform::Waveform;

use futures::{StreamExt, channel::mpsc};
use gpui::{
    Context, Entity, FocusHandle, Focusable, IntoElement, Modifiers, MouseButton, Render,
    SharedString, Stateful, Window, div, prelude::*, px, rgb,
};
use uuid::Uuid;

use crate::gpui_client::{
    dictation::{
        self, DownloadProgress, ModelError, ModelStatus, RecognitionError, RecognitionEvent,
        RecognitionSession,
    },
    preferences::{
        Language, Preferences,
        shortcuts::{
            self, DICTATION_HOLD_SHORTCUT, DICTATION_SHORTCUT, ModifierGesture, ModifierSide,
        },
    },
    right_panel::RightPanel,
    ui::{
        Button, ButtonAppearance, ButtonProgress, Icon, Palette, TextRole, dialog_card, label,
        popup,
    },
};

use super::{COMPOSER_ACTION_ICON_SIZE, Composer, SEND_SIZE, composer_field_palette};
use crate::gpui_client::ui::CONTROL_BORDER;

const HOLD_THRESHOLD_MS: u64 = 300;

/// Выбирает локализуемую подсказку по причине завершения записи.
fn recognition_error_key(error: RecognitionError) -> &'static str {
    match error {
        RecognitionError::ModelUnavailable | RecognitionError::ModelLoad => {
            "desktop.messenger.composer.dictationModelUnavailable"
        }
        RecognitionError::MicrophonePermissionDenied => {
            "desktop.messenger.composer.dictationMicrophonePermission"
        }
        RecognitionError::MicrophoneUnavailable | RecognitionError::MicrophoneFailed => {
            "desktop.messenger.composer.dictationMicrophoneUnavailable"
        }
        RecognitionError::MicrophoneDisconnected => {
            "desktop.messenger.composer.dictationMicrophoneDisconnected"
        }
        RecognitionError::AudioCaptureOverloaded | RecognitionError::AudioProcessingOverloaded => {
            "desktop.messenger.composer.dictationAudioOverloaded"
        }
        RecognitionError::Transcription => "desktop.messenger.composer.dictationRecognitionFailed",
    }
}

/// Проверяет, что все модификаторы назначенной комбинации ещё удерживаются.
fn modifiers_contain(current: Modifiers, required: Modifiers) -> bool {
    (!required.control || current.control)
        && (!required.alt || current.alt)
        && (!required.shift || current.shift)
        && (!required.platform || current.platform)
        && (!required.function || current.function)
}

/// Проверяет физическое состояние выбранной клавиши Command.
#[cfg(target_os = "macos")]
fn command_side_down(
    state: crate::platform::command_keys::CommandKeyState,
    side: ModifierSide,
) -> bool {
    match side {
        ModifierSide::LeftCommand => state.left,
        ModifierSide::RightCommand => state.right,
    }
}

/// Возвращает противоположную сторону, чтобы второй Command отменял одиночный жест.
#[cfg(target_os = "macos")]
fn other_command_side(side: ModifierSide) -> ModifierSide {
    match side {
        ModifierSide::LeftCommand => ModifierSide::RightCommand,
        ModifierSide::RightCommand => ModifierSide::LeftCommand,
    }
}

/// Проверяет, что отдельные Control, Option, Shift и Fn не вошли в жест Command.
#[cfg(target_os = "macos")]
fn no_other_modifiers(modifiers: Modifiers) -> bool {
    !modifiers.control && !modifiers.alt && !modifiers.shift && !modifiers.function
}

/// Текущее состояние локальной диктовки и кольцевого буфера уровней микрофона.
#[derive(Default)]
pub(super) struct DictationState {
    phase: Phase,                                    // Текущий этап загрузки или записи.
    waveform: Waveform,        // Последние уровни микрофона для волновой дорожки.
    background: bool,          // Скрытый композер принимает текст без возврата фокуса.
    transcript_expanded: bool, // Истина показывает редактор над дорожкой текущей записи.
    session: Option<RecognitionSession>, // Активная запись, если микрофон открыт.
    received: u64,             // Полученные байты модели.
    total: Option<u64>,        // Полный размер модели, если сервер его сообщил.
    error_key: Option<&'static str>, // Ключ локализованного объяснения последней ошибки.
    download_id: Option<Uuid>, // Отсекает события загрузки после отмены или повтора.
    modifier_gesture: ModifierGesture, // Общая последовательность модификаторов до отпускания.
    hold_owner: Option<HoldOwner>, // Источник, которому разрешено остановить удерживаемую запись.
    hold_arm_generation: u64,  // Отменяет таймер удержания после отпускания или лишнего ввода.
    pending_key_hold: Option<PendingKeyHold>, // Клавиша, ожидающая порога удержания.
    pending_modifier_hold: Option<(Modifiers, u64)>, // Жест модификаторов, ожидающий порога удержания.
    replaying_short_key: bool, // Пропускает повторную маршрутизацию восстановленного короткого нажатия.
    #[cfg(target_os = "macos")]
    command_keys: crate::platform::command_keys::CommandKeyState, // Состояние левой и правой Command.
    #[cfg(target_os = "macos")]
    pending_command_hold: Option<(ModifierSide, u64)>, // Сторона Command, ожидающая порога удержания.
    download_auto_start: bool, // Разрешает начать запись сразу после подтверждённой загрузки.
    pressed_shortcuts: HashSet<String>, // Защищает действия от автоповтора до отпускания клавиши.
    #[cfg(all(test, feature = "gpui-test"))]
    use_fake_session: bool, // UI-тесты не должны открывать реальный системный микрофон.
}

/// Источник удержания, которому принадлежит текущая сессия.
#[derive(Clone, Debug, PartialEq, Eq)]
enum HoldOwner {
    Pointer,                        // Нажатие на кнопку микрофона.
    ShortcutModifiers(Modifiers),   // Один или два удерживаемых модификатора.
    ShortcutKey(String, Modifiers), // Основная клавиша и её обязательные модификаторы.
    #[cfg(target_os = "macos")]
    ShortcutCommand(ModifierSide), // Одна физическая сторона Command.
}

/// Снимок клавиши, которую временно перехватили ради удерживаемой диктовки.
#[derive(Clone)]
struct PendingKeyHold {
    key: gpui::Keystroke, // Исходный ввод для вставки, если клавишу отпустили рано.
    generation: u64,      // Не даёт старому таймеру запустить уже отменённую клавишу.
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
    /// Останавливает запись только если она принадлежит данному источнику.
    fn release_owned_hold(&mut self, owner: &HoldOwner) -> bool {
        if self.hold_owner.as_ref() != Some(owner) {
            return false;
        }
        self.hold_owner = None;
        true
    }

    /// Завершает запись, только если тот же источник всё ещё владеет удержанием.
    fn release_hold(
        &mut self,
        owner: HoldOwner,
        editor: Entity<super::Editor>,
        cx: &mut Context<Composer>,
    ) {
        if !self.release_owned_hold(&owner) {
            return;
        }
        self.stop_or_cancel_recording(editor, cx);
        cx.notify();
    }

    /// Останавливает текущую запись либо отменяет её подготовку, не запуская новую.
    fn stop_or_cancel_recording(
        &mut self,
        editor: Entity<super::Editor>,
        cx: &mut Context<Composer>,
    ) {
        match self.phase {
            Phase::Starting(_) => self.cancel_recording(editor, cx),
            Phase::Recording(session_id) => {
                self.hold_owner = None;
                if let Some(session) = &self.session {
                    session.stop();
                    self.phase = Phase::Stopping(session_id);
                    self.waveform.freeze(Instant::now());
                    tracing::info!(event = "dictation_stop_requested", session_id = %session_id);
                }
            }
            _ => {}
        }
    }

    /// Прерывает обработку и оставляет текст, уже показанный в редакторе.
    fn cancel_recording(&mut self, editor: Entity<super::Editor>, cx: &mut Context<Composer>) {
        let (Phase::Starting(session_id)
        | Phase::Recording(session_id)
        | Phase::Stopping(session_id)) = self.phase
        else {
            return;
        };
        self.phase = Phase::Idle;
        if let Some(session) = self.session.take() {
            session.cancel();
        }
        editor.update(cx, |editor, cx| editor.finish_dictation(session_id, cx));
        self.hold_owner = None;
        self.transcript_expanded = false;
        self.waveform.clear();
        self.error_key = None;
        tracing::info!(event = "dictation_cancelled", session_id = %session_id);
        cx.notify();
    }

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
            Phase::Recording(_) => "desktop.messenger.composer.dictationStop",
            Phase::Stopping(_) => "desktop.messenger.composer.dictationProcessing",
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
        _panel: Option<Entity<RightPanel>>,
        palette: Palette,
        language: Language,
        focus: Option<FocusHandle>,
        cx: &mut Context<Composer>,
    ) -> Stateful<gpui::Div> {
        fn defer_action(
            target: gpui::WeakEntity<Composer>,
            action: fn(&mut Composer, &mut Window, &mut Context<Composer>),
            window: &mut Window,
            app: &mut gpui::App,
        ) {
            window
                .spawn(app, async move |cx| {
                    let _ = cx.update(|window, app| {
                        let _ = target.update(app, |composer, cx| action(composer, window, cx));
                    });
                })
                .detach();
        }

        let status = dictation::model_status(cx);
        let (icon, color, disabled) = match self.phase {
            Phase::Downloading => (Icon::Microphone, palette.accent, true),
            Phase::Starting(_) | Phase::Recording(_) => (Icon::Stop, palette.danger, false),
            Phase::Stopping(_) => (Icon::Pending, palette.text_secondary, true),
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
        let title_key = if Preferences::read(cx).dictation_button_hold_to_record
            && matches!(self.phase, Phase::Idle | Phase::Failed)
        {
            "desktop.messenger.composer.dictationHoldToRecord"
        } else {
            self.button_label_key()
        };
        let title = language.tr(title_key);
        let download_total = self.total.filter(|total| *total > 0);
        let title: SharedString = if matches!(self.phase, Phase::Downloading)
            && let Some(total) = download_total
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
        let icon_element = if icon == Icon::Microphone {
            icon.element(px(COMPOSER_ACTION_ICON_SIZE), rgb(0xffffff).into())
        } else {
            icon.element(px(20.), color)
        };
        let mut button = Button::new("composer-dictation-toggle", "");
        button.appearance = ButtonAppearance::Neutral;
        button.disabled = disabled;
        button = button.with_custom_icon(icon_element, px(35.));
        if matches!(self.phase, Phase::Downloading) {
            let progress = match download_total {
                Some(total) => ButtonProgress::Determinate {
                    min: 0.0,
                    max: total as f64,
                    value: self.received as f64,
                },
                None => ButtonProgress::Indeterminate,
            };
            button = button
                .with_progress(progress, Preferences::animations_enabled(cx))
                .with_progress_selector("composer-dictation-download-progress");
        }
        let hold_to_record = Preferences::read(cx).dictation_button_hold_to_record;
        let click_target = target.clone();
        let press_target = target.clone();
        let release_target = target.clone();
        let release_outside_target = target;
        let button = button.render_event(palette, focus.as_ref(), move |event, window, app| {
            if hold_to_record && !event.is_keyboard() {
                return;
            }
            // Обработчик кнопки может идти из layout/event update. Переносим update на следующий GPUI task.
            defer_action(
                click_target.clone(),
                Composer::toggle_dictation_button,
                window,
                app,
            );
        });
        let button = if hold_to_record {
            button
                .on_mouse_down(MouseButton::Left, move |_, window, app| {
                    if disabled {
                        return;
                    }
                    defer_action(
                        press_target.clone(),
                        Composer::press_dictation_button,
                        window,
                        app,
                    );
                })
                .on_mouse_up(MouseButton::Left, move |_, window, app| {
                    defer_action(
                        release_target.clone(),
                        Composer::release_dictation_button,
                        window,
                        app,
                    );
                })
                .on_mouse_up_out(MouseButton::Left, move |_, window, app| {
                    defer_action(
                        release_outside_target.clone(),
                        Composer::release_dictation_button,
                        window,
                        app,
                    );
                })
        } else {
            button
        };
        button
            .size(px(40.))
            .p(px(0.))
            .bg(rgb(0x4b4b4b))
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
            Phase::Starting(_) | Phase::Recording(_) => self.stop_or_cancel_recording(editor, cx),
            Phase::Downloading | Phase::Stopping(_) => {}
            _ => match dictation::model_status(cx) {
                ModelStatus::Ready(_) => self.start_recording(editor, window, cx),
                ModelStatus::Missing | ModelStatus::Invalid => {
                    self.download_auto_start = true;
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
                                    if composer.dictation.download_auto_start {
                                        composer.dictation.start_recording(editor, window, app);
                                    }
                                    composer.dictation.download_auto_start = false;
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
            Ok((session, events)) => {
                self.receive_recognition(session_id, session, events, window, cx)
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

    /// Привязывает поток распознавания к редактору, создавшему запись.
    fn receive_recognition(
        &mut self,
        session_id: Uuid,
        session: RecognitionSession,
        mut events: futures::channel::mpsc::UnboundedReceiver<RecognitionEvent>,
        window: &Window,
        cx: &mut Context<Composer>,
    ) {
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
                        if !composer.dictation.background
                            && (disclosure_removed
                                || (focus != previous_focus && previous_focus.is_focused(window))
                                || (!composer.dictation.blocks_submission()
                                    && composer.dictation_cancel_focus.is_focused(window)))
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
                self.hold_owner = None;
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
                self.hold_owner = None;
                self.phase = Phase::Failed;
                self.transcript_expanded = false;
                self.error_key = Some(recognition_error_key(error));
                self.waveform.clear();
                tracing::warn!(event = "dictation_recognition_failed", session_id = %session_id, reason = ?error);
            }
        }
    }

    /// Отменяет незавершённый хвост и оставляет последний показанный текст перед ручной правкой.
    pub(super) fn editor_changed(&mut self) {
        if let Some(session) = &self.session {
            let (Phase::Starting(session_id)
            | Phase::Recording(session_id)
            | Phase::Stopping(session_id)) = self.phase
            else {
                return;
            };
            session.cancel();
            self.session = None;
            self.phase = Phase::Idle;
            self.hold_owner = None;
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
    /// Сообщает, нужно ли держать композер после перехода в другой разговор.
    pub(in crate::gpui_client) fn has_active_dictation(&self) -> bool {
        self.dictation.blocks_submission()
    }

    /// Отпускает микрофон при уходе из чата, чтобы модель дописала принятый звук в фоне.
    pub(in crate::gpui_client) fn park_dictation(&mut self, cx: &mut Context<Self>) {
        self.dictation.background = true;
        self.cancel_held_dictation(cx);
        self.dictation
            .stop_or_cancel_recording(self.editor.clone(), cx);
    }

    /// Возвращает управление записью после повторного открытия её чата.
    pub(super) fn resume_dictation(&mut self) {
        self.dictation.background = false;
    }

    /// Прерывает распознавание при явной отмене или отзыве доступа к разговору.
    pub(in crate::gpui_client) fn cancel_dictation(&mut self, cx: &mut Context<Self>) {
        self.dictation.cancel_recording(self.editor.clone(), cx);
    }

    /// Показывает отдельную кнопку отмены рядом с обычной остановкой.
    pub(super) fn dictation_cancel_button(
        &self,
        palette: Palette,
        locale: Language,
        cx: &Context<Self>,
    ) -> Stateful<gpui::Div> {
        let id = "composer-dictation-cancel";
        let target = cx.entity().downgrade();
        let title: SharedString = locale
            .tr("desktop.messenger.composer.dictationCancelRecognition")
            .into();
        Button::new(id, "")
            .with_custom_icon(Icon::Close.element(px(20.), palette.danger), px(20.))
            .render(
                palette,
                Some(&self.dictation_cancel_focus),
                move |window, app| {
                    let _ = target.update(app, |composer, cx| {
                        composer.cancel_dictation(cx);
                        window.focus(&composer.editor_focus(cx));
                    });
                },
            )
            .size(SEND_SIZE)
            .p(px(0.))
            .bg(rgb(0x4b4b4b))
            .debug_selector(move || id.into())
            .tooltip(move |_, app| popup::tooltip(palette, title.clone(), app))
    }

    /// Сбрасывает незавершённые жесты и останавливает запись, принадлежащую удержанию.
    pub(super) fn cancel_held_dictation(&mut self, cx: &mut Context<Self>) {
        self.dictation.hold_arm_generation = self.dictation.hold_arm_generation.wrapping_add(1);
        self.dictation.pending_key_hold = None;
        self.dictation.pending_modifier_hold = None;
        #[cfg(target_os = "macos")]
        {
            self.dictation.pending_command_hold = None;
        }
        self.dictation.modifier_gesture.reset();
        self.dictation.pressed_shortcuts.clear();
        if let Some(owner) = self.dictation.hold_owner.clone() {
            self.dictation.release_hold(owner, self.editor.clone(), cx);
        }
    }

    /// Обрабатывает чистые жесты модификаторов внутри сфокусированного композера.
    pub(super) fn dictation_modifiers_changed(
        &mut self,
        modifiers: Modifiers,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let settings = Preferences::read(cx);
        if !settings.hotkeys_enabled
            || !window.is_window_active()
            || self
                .right_panel
                .as_ref()
                .is_some_and(|panel| panel.read(cx).has_modal())
        {
            self.dictation.modifier_gesture.reset();
            self.dictation.hold_arm_generation = self.dictation.hold_arm_generation.wrapping_add(1);
            self.dictation.pending_key_hold = None;
            self.dictation.pending_modifier_hold = None;
            #[cfg(target_os = "macos")]
            {
                self.dictation.pending_command_hold = None;
            }
            return;
        }
        let toggle_mask = DICTATION_SHORTCUT
            .binding(&settings)
            .and_then(shortcuts::parse_modifier_binding);
        let hold_mask = DICTATION_HOLD_SHORTCUT
            .binding(&settings)
            .and_then(shortcuts::parse_modifier_binding);
        let toggle_done = self.dictation.modifier_gesture.update(modifiers);
        if self
            .dictation
            .pending_modifier_hold
            .is_some_and(|(required, _)| {
                required != modifiers || !self.dictation.modifier_gesture.matches_active(modifiers)
            })
        {
            self.dictation.pending_modifier_hold = None;
            self.dictation.hold_arm_generation = self.dictation.hold_arm_generation.wrapping_add(1);
        }
        #[cfg(target_os = "macos")]
        if (modifiers.control || modifiers.alt || modifiers.shift || modifiers.function)
            && self.dictation.pending_command_hold.take().is_some()
        {
            self.dictation.hold_arm_generation = self.dictation.hold_arm_generation.wrapping_add(1);
        }
        if self
            .dictation
            .pending_key_hold
            .as_ref()
            .is_some_and(|pending| pending.key.modifiers != modifiers)
        {
            if let Some(pending) = self.dictation.pending_key_hold.take() {
                self.dictation.hold_arm_generation =
                    self.dictation.hold_arm_generation.wrapping_add(1);
                self.replay_short_hold_key(&pending.key, window, cx);
            }
        }
        let released_owner = match self.dictation.hold_owner.clone() {
            Some(HoldOwner::ShortcutModifiers(required))
                if !modifiers_contain(modifiers, required) =>
            {
                Some(HoldOwner::ShortcutModifiers(required))
            }
            Some(HoldOwner::ShortcutKey(key, required))
                if !modifiers_contain(modifiers, required) =>
            {
                Some(HoldOwner::ShortcutKey(key, required))
            }
            _ => None,
        };
        if let Some(owner) = released_owner {
            self.dictation.release_hold(owner, self.editor.clone(), cx);
        }
        if modifiers.modified()
            && hold_mask == Some(modifiers)
            && self.dictation.modifier_gesture.matches_active(modifiers)
        {
            self.dictation.hold_arm_generation = self.dictation.hold_arm_generation.wrapping_add(1);
            let generation = self.dictation.hold_arm_generation;
            self.dictation.pending_modifier_hold = Some((modifiers, generation));
            let target = cx.entity().downgrade();
            window
                .spawn(cx, async move |cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(HOLD_THRESHOLD_MS))
                        .await;
                    let _ = cx.update(|window, app| {
                        let _ = target.update(app, |composer, cx| {
                            if composer.dictation.pending_modifier_hold
                                == Some((modifiers, generation))
                                && composer.dictation.hold_arm_generation == generation
                                && window.modifiers() == modifiers
                                && DICTATION_HOLD_SHORTCUT
                                    .binding(Preferences::read(cx))
                                    .and_then(shortcuts::parse_modifier_binding)
                                    == Some(modifiers)
                                && composer
                                    .dictation
                                    .modifier_gesture
                                    .matches_active(modifiers)
                                && composer.dictation_can_start(window, cx)
                            {
                                composer.dictation.pending_modifier_hold = None;
                                composer.begin_held_recording(
                                    HoldOwner::ShortcutModifiers(modifiers),
                                    window,
                                    cx,
                                );
                                composer.dictation.modifier_gesture.cancel();
                            }
                        });
                    });
                })
                .detach();
        }
        if toggle_done.is_some()
            && toggle_done == toggle_mask
            && self.dictation.hold_owner.is_none()
        {
            self.toggle_dictation_button(window, cx);
        }
    }

    /// Принимает физические состояния Command, которые GPUI объединяет в один модификатор.
    #[cfg(target_os = "macos")]
    pub(in crate::gpui_client) fn dictation_command_keys_changed(
        &mut self,
        state: crate::platform::command_keys::CommandKeyState,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let previous = self.dictation.command_keys;
        self.dictation.command_keys = state;
        if self
            .dictation
            .pending_command_hold
            .is_some_and(|(side, _)| !command_side_down(state, side))
        {
            self.dictation.pending_command_hold = None;
            self.dictation.hold_arm_generation = self.dictation.hold_arm_generation.wrapping_add(1);
        }
        if let Some((pending_side, _)) = self.dictation.pending_command_hold
            && command_side_down(state, pending_side)
            && command_side_down(state, other_command_side(pending_side))
        {
            self.dictation.pending_command_hold = None;
            self.dictation.hold_arm_generation = self.dictation.hold_arm_generation.wrapping_add(1);
        }
        if let Some(HoldOwner::ShortcutCommand(side)) = self.dictation.hold_owner.clone()
            && !command_side_down(state, side)
        {
            self.dictation
                .release_hold(HoldOwner::ShortcutCommand(side), self.editor.clone(), cx);
        }
        let settings = Preferences::read(cx);
        let binding = DICTATION_HOLD_SHORTCUT.binding(&settings);
        let side = binding.and_then(shortcuts::parse_modifier_side);
        let newly_pressed = side
            .filter(|side| !command_side_down(previous, *side) && command_side_down(state, *side));
        let Some(side) = newly_pressed else {
            return;
        };
        if command_side_down(state, other_command_side(side)) {
            return;
        }
        if !settings.hotkeys_enabled
            || !self.dictation_focus_scope.contains_focused(window, cx)
            || !window.is_window_active()
            || !no_other_modifiers(window.modifiers())
            || self
                .right_panel
                .as_ref()
                .is_some_and(|panel| panel.read(cx).has_modal())
        {
            return;
        }
        self.dictation.hold_arm_generation = self.dictation.hold_arm_generation.wrapping_add(1);
        let generation = self.dictation.hold_arm_generation;
        self.dictation.pending_command_hold = Some((side, generation));
        let target = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(HOLD_THRESHOLD_MS))
                    .await;
                let _ = cx.update(|window, app| {
                    let _ = target.update(app, |composer, cx| {
                        if composer.dictation.pending_command_hold == Some((side, generation))
                            && DICTATION_HOLD_SHORTCUT
                                .binding(Preferences::read(cx))
                                .and_then(shortcuts::parse_modifier_side)
                                == Some(side)
                            && command_side_down(composer.dictation.command_keys, side)
                            && !command_side_down(
                                composer.dictation.command_keys,
                                other_command_side(side),
                            )
                            && no_other_modifiers(window.modifiers())
                            && composer.dictation_can_start(window, cx)
                        {
                            composer.dictation.pending_command_hold = None;
                            composer.dictation.modifier_gesture.cancel();
                            composer.begin_held_recording(
                                HoldOwner::ShortcutCommand(side),
                                window,
                                cx,
                            );
                        }
                    });
                });
            })
            .detach();
    }

    /// Обрабатывает клавиши до их обычных действий GPUI, оставаясь внутри текущего окна.
    pub(super) fn dictation_ordinary_key(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.dictation_focus_scope.contains_focused(window, cx) {
            return false;
        }
        if self.dictation.replaying_short_key {
            return false;
        }
        if self.editor.read(cx).composing() {
            return false;
        }
        if matches!(
            key.key.as_str(),
            "control" | "alt" | "shift" | "platform" | "function"
        ) {
            return false;
        }
        if !window.is_window_active()
            || !Preferences::read(cx).hotkeys_enabled
            || self
                .right_panel
                .as_ref()
                .is_some_and(|panel| panel.read(cx).has_modal())
        {
            return false;
        }
        let identity = key.key.clone();
        if self.dictation.pressed_shortcuts.contains(&identity) {
            return true;
        }
        if let Some(pending) = self.dictation.pending_key_hold.take() {
            self.replay_short_hold_key(&pending.key, window, cx);
        }
        #[cfg(target_os = "macos")]
        if self.dictation.pending_command_hold.take().is_some() {
            self.dictation.hold_arm_generation = self.dictation.hold_arm_generation.wrapping_add(1);
        }
        self.dictation.modifier_gesture.cancel();
        self.dictation.pending_modifier_hold = None;
        self.dictation.hold_arm_generation = self.dictation.hold_arm_generation.wrapping_add(1);
        let Some(shortcut) = shortcuts::matching(key, Preferences::read(cx), true)
            .filter(|shortcut| shortcut.is_dictation())
        else {
            return false;
        };
        if shortcut.id == DICTATION_HOLD_SHORTCUT.id
            && key.modifiers == Modifiers::default()
            && !self.editor.read(cx).focus_handle(cx).is_focused(window)
        {
            return false;
        }
        if !self.dictation.pressed_shortcuts.insert(identity.clone()) {
            return true;
        }
        if shortcut.id == DICTATION_SHORTCUT.id {
            self.toggle_dictation_button(window, cx);
        } else {
            let generation = self.dictation.hold_arm_generation;
            self.dictation.pending_key_hold = Some(PendingKeyHold {
                key: key.clone(),
                generation,
            });
            let trigger_key = key.clone();
            let target = cx.entity().downgrade();
            window
                .spawn(cx, async move |cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_millis(HOLD_THRESHOLD_MS))
                        .await;
                    let _ = cx.update(|window, app| {
                        let _ = target.update(app, |composer, cx| {
                            let still_pending = composer
                                .dictation
                                .pending_key_hold
                                .as_ref()
                                .is_some_and(|pending| pending.generation == generation);
                            if still_pending
                                && DICTATION_HOLD_SHORTCUT
                                    .binding(Preferences::read(cx))
                                    .and_then(|binding| gpui::Keystroke::parse(binding).ok())
                                    .is_some_and(|assigned| {
                                        assigned.key == trigger_key.key
                                            && assigned.modifiers == trigger_key.modifiers
                                    })
                                && window.is_window_active()
                                && modifiers_contain(window.modifiers(), trigger_key.modifiers)
                                && composer.dictation_can_start(window, cx)
                            {
                                composer.dictation.pending_key_hold = None;
                                composer.begin_held_recording(
                                    HoldOwner::ShortcutKey(identity, trigger_key.modifiers),
                                    window,
                                    cx,
                                );
                            }
                        });
                    });
                })
                .detach();
        }
        true
    }

    /// Завершает горячую клавишу удержания после отпускания самой клавиши.
    pub(super) fn dictation_key_released(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.dictation.replaying_short_key {
            return;
        }
        self.dictation.pressed_shortcuts.remove(&key.key);
        if self
            .dictation
            .pending_key_hold
            .as_ref()
            .is_some_and(|pending| pending.key.key == key.key)
        {
            if let Some(pending) = self.dictation.pending_key_hold.take() {
                self.dictation.hold_arm_generation =
                    self.dictation.hold_arm_generation.wrapping_add(1);
                if self.dictation_focus_scope.contains_focused(window, cx)
                    && window.is_window_active()
                    && !self
                        .right_panel
                        .as_ref()
                        .is_some_and(|panel| panel.read(cx).has_modal())
                {
                    self.replay_short_hold_key(&pending.key, window, cx);
                }
            }
        }
        if let Some(HoldOwner::ShortcutKey(held_key, required)) = self.dictation.hold_owner.clone()
            && held_key == key.key
        {
            self.dictation.release_hold(
                HoldOwner::ShortcutKey(held_key, required),
                self.editor.clone(),
                cx,
            );
        }
    }

    /// Возвращает короткое нажатие редактору, если оно содержало обычный символ.
    fn replay_short_hold_key(
        &mut self,
        key: &gpui::Keystroke,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !key.modifiers.modified() {
            let text = key
                .key_char
                .as_deref()
                .or_else(|| (key.key == "space").then_some(" "));
            if let Some(text) = text {
                self.editor
                    .update(cx, |editor, cx| editor.insert_dictation_replay(text, cx));
                return;
            }
        }
        // Обычная команда возвращается после текущего события, чтобы не входить в GPUI рекурсивно.
        let handle = window.window_handle();
        let target = cx.entity().downgrade();
        let scope = self.dictation_focus_scope.clone();
        let keystroke = key.clone();
        cx.defer(move |app| {
            let _ = handle.update(app, |_, window, app| {
                if !window.is_window_active() || !scope.contains_focused(window, app) {
                    return;
                }
                let replay = target.update(app, |composer, cx| {
                    if composer
                        .right_panel
                        .as_ref()
                        .is_some_and(|panel| panel.read(cx).has_modal())
                    {
                        return false;
                    }
                    composer.dictation.replaying_short_key = true;
                    true
                });
                if !replay.unwrap_or(false) {
                    return;
                }
                let _ = window.dispatch_keystroke(keystroke, app);
                let _ = target.update(app, |composer, _| {
                    composer.dictation.replaying_short_key = false;
                });
            });
        });
    }

    /// Проверяет, можно ли сейчас начать запись из горячей клавиши.
    fn dictation_can_start(&self, window: &Window, cx: &Context<Self>) -> bool {
        self.dictation_focus_scope.contains_focused(window, cx)
            && window.is_window_active()
            && !self
                .right_panel
                .as_ref()
                .is_some_and(|panel| panel.read(cx).has_modal())
            && Preferences::read(cx).hotkeys_enabled
            && matches!(self.dictation.phase, Phase::Idle | Phase::Failed)
    }

    /// Запускает захват и записывает источник, которому разрешено его остановить.
    fn begin_held_recording(
        &mut self,
        owner: HoldOwner,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.dictation_can_start(window, cx) {
            return;
        }
        match dictation::model_status(cx) {
            ModelStatus::Ready(_) => {
                self.dictation
                    .start_recording(self.editor.clone(), window, cx);
                if matches!(
                    self.dictation.phase,
                    Phase::Starting(_) | Phase::Recording(_)
                ) {
                    self.dictation.hold_owner = Some(owner);
                }
            }
            ModelStatus::Missing | ModelStatus::Invalid => {
                self.dictation.download_auto_start = false;
                self.dictation.open_confirmation(
                    self.editor.clone(),
                    self.address.clone(),
                    self.right_panel.clone(),
                    window,
                    cx,
                );
            }
        }
    }

    /// Выполняет штатное переключение кнопки микрофона, включая доступность с клавиатуры.
    pub(super) fn toggle_dictation_button(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dictation.toggle(
            self.address.clone(),
            self.editor.clone(),
            self.right_panel.clone(),
            window,
            cx,
        );
    }

    /// Начинает удерживаемую запись от кнопки, если включён соответствующий режим.
    pub(super) fn press_dictation_button(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !Preferences::read(cx).dictation_button_hold_to_record {
            return;
        }
        if matches!(
            self.dictation.phase,
            Phase::Starting(_) | Phase::Recording(_)
        ) {
            if self.dictation.hold_owner != Some(HoldOwner::Pointer) {
                self.dictation.toggle(
                    self.address.clone(),
                    self.editor.clone(),
                    self.right_panel.clone(),
                    window,
                    cx,
                );
            }
            return;
        }
        if self.dictation.hold_owner.is_some() {
            return;
        }
        if !matches!(self.dictation.phase, Phase::Idle | Phase::Failed) {
            return;
        }
        if matches!(dictation::model_status(cx), ModelStatus::Ready(_)) {
            self.dictation
                .start_recording(self.editor.clone(), window, cx);
            if matches!(
                self.dictation.phase,
                Phase::Starting(_) | Phase::Recording(_)
            ) {
                self.dictation.hold_owner = Some(HoldOwner::Pointer);
            }
        } else {
            // Удержание, открывшее подтверждение загрузки, не запускает микрофон позднее само.
            self.dictation.download_auto_start = false;
            self.dictation.open_confirmation(
                self.editor.clone(),
                self.address.clone(),
                self.right_panel.clone(),
                window,
                cx,
            );
        }
        cx.notify();
    }

    /// Завершает только ту запись, которую начала кнопка указателя.
    pub(super) fn release_dictation_button(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dictation
            .release_hold(HoldOwner::Pointer, self.editor.clone(), cx);
    }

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

    /// Подключает те же подписки, позволяя тесту управлять временем результата модели.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn start_controlled_dictation_for_test(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> (
        Uuid,
        futures::channel::mpsc::UnboundedSender<RecognitionEvent>,
    ) {
        let session_id = Uuid::new_v4();
        assert!(
            self.editor
                .update(cx, |editor, cx| editor.begin_dictation(session_id, cx))
        );
        let (sender, events) = futures::channel::mpsc::unbounded();
        self.dictation.receive_recognition(
            session_id,
            RecognitionSession::controlled_for_ui_test(),
            events,
            window,
            cx,
        );
        cx.notify();
        (session_id, sender)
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

    /// Сообщает UI-тесту, что модель ещё загружается.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn is_dictation_downloading_for_test(&self) -> bool {
        matches!(self.dictation.phase, Phase::Downloading)
    }

    /// Устанавливает тестовые байты загрузки без запуска фонового потока.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn prepare_dictation_downloading_for_test(
        &mut self,
        received: u64,
        total: Option<u64>,
        cx: &mut Context<Self>,
    ) {
        self.dictation.phase = Phase::Downloading;
        self.dictation.received = received;
        self.dictation.total = total;
        cx.notify();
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

/// Диалог, который показывает выбранную модель и её размер до начала загрузки.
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
        let model = dictation::model_store(cx);
        const MIB: u64 = 1024 * 1024;
        let size_mib = ((model.download_size() + MIB / 2) / MIB).to_string();
        let model_details: SharedString = language
            .tr_with(
                "desktop.messenger.composer.dictationModelSize",
                &[("model", model.display_name()), ("size", &size_mib)],
            )
            .into();
        let composer = self.composer.clone();
        let panel = self.panel.clone();
        let mut cancel_button = Button::new(
            "dictation-model-cancel",
            language.tr("desktop.messenger.composer.dictationCancel"),
        );
        cancel_button.appearance = ButtonAppearance::Neutral;
        let cancel = cancel_button
            .render(palette, None, move |window, app| {
                if let Some(panel) = panel.upgrade() {
                    panel.update(app, |panel, cx| panel.close_modal(window, cx));
                }
                tracing::info!(event = "dictation_confirmation_cancelled");
            })
            .debug_selector(|| "dictation-model-cancel".into());
        let panel = self.panel.clone();
        let accept_composer = composer.clone();
        let mut confirm_button = Button::new(
            "dictation-model-download",
            language.tr("desktop.messenger.composer.dictationDownload"),
        );
        confirm_button.appearance = ButtonAppearance::Primary;
        let confirm = confirm_button
            .render(palette, None, move |window, app| {
                if let Some(composer) = accept_composer.upgrade() {
                    let panel = panel.upgrade();
                    composer.update(app, |composer, cx| {
                        composer.dictation.start_download(panel, window, cx)
                    });
                }
            })
            .debug_selector(|| "dictation-model-download".into());
        let body = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(label(
                palette,
                TextRole::Body,
                language.tr("desktop.messenger.composer.dictationConfirmBody"),
            ))
            .child(
                label(palette, TextRole::Caption, model_details.clone())
                    .debug_selector(|| model_details.to_string()),
            );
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
    use super::{DictationState, Language, Phase, RecognitionError, recognition_error_key};
    use uuid::Uuid;

    /// При отключении микрофона и перегрузке захвата показывает разные подсказки.
    #[test]
    fn recognition_errors_explain_disconnection_and_overload() {
        let disconnected = recognition_error_key(RecognitionError::MicrophoneDisconnected);
        let overloaded = recognition_error_key(RecognitionError::AudioCaptureOverloaded);
        assert_eq!(
            recognition_error_key(RecognitionError::AudioProcessingOverloaded),
            overloaded
        );
        assert_eq!(
            Language::Ru.tr(disconnected),
            "Микрофон отключился. Подключите его и попробуйте снова."
        );
        assert_eq!(
            Language::En.tr(overloaded),
            "Dictation stopped because audio processing fell behind. Try again."
        );
    }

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

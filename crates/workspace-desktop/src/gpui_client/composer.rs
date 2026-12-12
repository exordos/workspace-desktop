//! Собирает редактор сообщения, состояние проверки темы и типизированные действия отправки.
//! Экран разговора передаёт эти действия в рабочий поток; здесь остаются текст и его версия.

mod attachment_upload;
mod dictation;
mod draft;
mod editor;
mod fragments;
mod poll_dialog;
mod reference_source;
mod replies;
mod source;
mod sticker_picker;
mod time_insert;
mod toolbar;
mod toolbar_preferences;

use std::sync::Arc;

use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, IntoElement, Pixels,
    Render, SharedString, Subscription, WeakEntity, Window, div, prelude::*, px, rgb,
};
use uuid::Uuid;
use workspace_core::{
    messenger::{
        encryption::{ProtectedMessage, fragments::FragmentEdit},
        history::MediaAccess,
        quote::{Source as QuoteSource, SourceCheckError},
        send::{PlainSendTarget, PreparedPoll, SendError},
        sticker_reference::contains_sticker_image,
    },
    storage::HistoryMessage,
};

pub(super) use self::draft::DraftBuffer;
pub use self::editor::Editor;
pub(in crate::gpui_client) use self::editor::Format;
pub(super) use self::replies::{ReplyAction, ReplyQuote, ReplyText};
pub(super) use self::source::{
    DestinationError, QueueWriteOutcome, ResolvedDestination, SendSource,
};
use self::{
    attachment_upload::{AttachmentDrag, AttachmentState},
    draft::{DraftSend, DraftSession},
    editor::{EditPreviousRequested, PasteFilesRequested, PasteImageRequested, SubmitRequested},
    poll_dialog::{PollDialog, PollDialogEvent},
    reference_source::ReferenceDirectory,
    replies::Replies,
    sticker_picker::MediaPopup,
    time_insert::TimeInsert,
};
use super::{
    contracts::{ConversationAddress, ConversationReply},
    preferences::{Language, Preferences},
    runtime::RuntimeClient,
    ui::{
        Button, ButtonAppearance, CONTROL_BORDER, FieldAppearance, Icon, Palette, SURFACE_RADIUS,
        TextRole, field, label,
    },
};

use self::editor::DictationEdited;
use super::right_panel::RightPanel;
use toolbar::{ICON_BUTTON_SIZE, Toolbar, ToolbarExtras, icon_button};
use toolbar_preferences::ToolbarPreferences;

/// Загружает выбор панели для штатного приложения до построения редактора.
pub(super) fn install_toolbar_preferences(profile: &std::path::Path, app: &mut App) {
    ToolbarPreferences::install(profile, app);
}

const MAX_MESSAGE_CHARS: usize = 40_000;
const SEND_SIZE: Pixels = px(40.);
// Иконки основных действий используют общую сетку SVG 24 × 24.
const COMPOSER_ACTION_ICON_SIZE: f32 = 24.;
const FIELD_ACTION_GAP: Pixels = px(20.);
const ACTION_GAP: Pixels = px(8.);
const COMPOSER_INSET: Pixels = px(8.);
const COMPOSER_FIELD_BACKGROUND: u32 = 0x1b1b1d;
const COMPOSER_OUTER_INSET: Pixels = px(12.);

/// Применяет постоянные цвета внутреннего поля, не меняя окружающую тему окна.
pub(super) fn composer_field_palette(mut palette: Palette) -> Palette {
    palette.field = rgb(COMPOSER_FIELD_BACKGROUND).into();
    palette.text = rgb(0xffffff).into();
    palette.text_muted = rgb(0x707070).into();
    palette
}

/// Возвращает цвет рамки внутреннего поля, совпадающий с его поверхностью.
pub(super) fn composer_field_border_color(_appearance: FieldAppearance) -> u32 {
    COMPOSER_FIELD_BACKGROUND
}

/// Точная тема и режим, которые подтвердили перед добавлением сообщения в очередь.
enum Destination {
    Unchecked,      // Проверка ещё не запущена или доступ к истории изменился.
    Checking(Uuid), // Идентификатор текущей проверки темы.
    Ready {
        topic: Uuid,     // UUID подтверждённой темы отправки.
        encrypted: bool, // Защищённый режим не использует локальный черновик открытого текста.
        check_id: Uuid,  // Идентификатор проверки, которая подтвердила тему.
    },
    Unavailable(DestinationError), // Причина, по которой сообщение нельзя поставить в очередь.
}

/// Идентификатор записи, версии черновика и подтверждения цели на момент нажатия.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Attempt {
    pub op_id: Uuid,         // Связывает нажатие, работу с очередью и ответ редактору.
    version: u64,            // Версия текста, которую пользователь отправил.
    replies_version: u64,    // Версия выбранных цитат в снимке.
    destination_check: Uuid, // Подтверждение цели, с которым начата отправка.
    preserve_draft: bool,    // Отдельное сообщение со стикером оставляет черновик как есть.
}

/// Отправляемый ввод, который можно вернуть, пока очередь не приняла сообщение.
struct SendingDraft {
    text: zeroize::Zeroizing<String>, // Текст поля до очистки, включая ссылки редактора.
    replies: Replies,                 // Вкладки со снимками и доступом к источникам цитат.
    fragment_new_key: bool,           // Выбор поколения ключа для этой отправки.
}

/// Одна запись в очередь или правка, которую композер ещё ждёт.
struct Writing {
    attempt: Attempt,                    // Снимок нажатия и разрешения темы.
    draft: Option<SendingDraft>, // Только новая отправка освобождает поле под следующий ввод.
    deferred: Option<QueueWriteOutcome>, // Ошибка ждёт, пока завершится системный ввод.
}

/// Снимок одного намерения отправить текст.
#[derive(Clone)]
pub(super) struct Submission {
    pub address: ConversationAddress, // Разговор, его владелец, поколение и ревизия перехода.
    pub attempt: Attempt,             // Идентификатор операции и версия исходного черновика.
    pub topic: Uuid,                  // Отдельная тема для отправки, подтверждённая сервером.
    pub markdown: String,             // Текст на момент нажатия; не попадает в журнал.
    pub encrypted: bool,              // Истинно только после проверки защищённого режима Core.
    pub fragment_new_key: Option<bool>, // Для смешанного Markdown задаёт выбор поколения отправки.
    pub edit: Option<HistoryMessage>, // Исходный конверт и метаданные при правке.
    pub fragment_edit: Option<std::sync::Arc<FragmentEdit>>, // Разрешение на правку смешанного Markdown.
    pub quote_sources: Vec<QuoteSource>,                     // Исходники структурированных ответов.
    pub protected_sources: Vec<HistoryMessage>, // Версии защищённых оригиналов для отправки.
    pub draft: Option<std::sync::Arc<DraftSend>>, // Локальная версия, которую получит исходящая очередь.
}

/// Намерение, которое редактор передаёт экрану разговора.
pub(super) enum ComposerEvent {
    Send(Box<Submission>), // Просьба сохранить подготовленный текст в очереди.
    StickerDeleted(Uuid),  // Каталог подтвердил удаление стикера из открытого разговора.
    DestinationChanged,    // Экрану нужно обновить нижнюю область и действия ответа.
    DraftRestored,         // Истории нужно заполнить доступные предпросмотры восстановленных цитат.
    EditPrevious,          // Пустой защищённый редактор просит точную версию последнего сообщения.
    CreatePoll {
        attempt: Uuid,
        snapshot: PreparedPoll,
    }, // Просьба отправить закреплённый poll payload.
}

/// Пояснение к той попытке, которая не попала в очередь.
#[derive(Clone, Copy)]
enum WriteFailure {
    Queue,                   // Запись в хранилище не подтверждена.
    Quote(SourceCheckError), // Сервер не подтвердил источники.
    Edit,                    // Правка не подтверждена сервером.
}

impl WriteFailure {
    /// Подсказывает, нужно ли восстановить цитату или повторить попытку.
    fn text(self, language: Language) -> &'static str {
        language.tr(match self {
            Self::Queue => "desktop.messenger.composer.queueFailed",
            Self::Edit => "desktop.messenger.composer.editFailed",
            Self::Quote(SourceCheckError::Missing) => "desktop.messenger.composer.quoteMissing",
            Self::Quote(SourceCheckError::Changed) => "desktop.messenger.composer.quoteChanged",
            Self::Quote(SourceCheckError::Unavailable) => {
                "desktop.messenger.composer.quoteCheckFailed"
            }
        })
    }
}

/// Открытая правка и доступ к той версии, с которой начал работать пользователь.
struct ProtectedEdit {
    expected: HistoryMessage, // Только шифротекст и метаданные исходной строки.
    access: EditAccess,       // Отзывной доступ к исходному тексту и всем нужным поколениям.
    draft: zeroize::Zeroizing<String>, // Незаконченный ввод до начала правки.
    draft_replies: Option<Replies>, // Вкладки обычного черновика, временно убранные с поля.
    _watch: Option<gpui::Task<()>>, // Для смешанной правки слушает отзыв ключа исходного чата.
}

/// Разрешение исходного сообщения, которое проверяется до продолжения правки.
#[derive(Clone)]
enum EditAccess {
    Whole(std::sync::Arc<ProtectedMessage>), // Точный ключ целиком зашифрованного тела.
    Fragments(std::sync::Arc<FragmentEdit>), // Все ключи исходных фрагментов.
}

impl EditAccess {
    /// Выполняет короткое действие под разрешением исходной правки.
    fn with_current<T>(&self, action: impl FnOnce() -> T) -> Option<T> {
        match self {
            Self::Whole(access) => access.with_current(action),
            Self::Fragments(edit) => edit.with_markdown(|_| action()),
        }
    }

    /// Проверяет права на дальнейшую работу с открытой строкой.
    fn current(&self) -> bool {
        self.with_current(|| ()).is_some()
    }

    /// Возвращает разрешение для соответствующей ветки рабочего запроса.
    fn fragments(&self) -> Option<std::sync::Arc<FragmentEdit>> {
        match self {
            Self::Fragments(edit) => Some(edit.clone()),
            Self::Whole(_) => None,
        }
    }
}

/// Получает кадр через экран, который держит актуальный допуск к источнику цитаты.
type ReplyThumbnail =
    Box<dyn Fn(Uuid, Option<&Arc<ProtectedMessage>>, Palette, &mut App) -> Option<AnyElement>>;

/// Связывает форму с композером на время работы общего модального слоя.
struct OpenPoll {
    dialog: WeakEntity<PollDialog>, // Модальный слой владеет формой до закрытия.
    address: ConversationAddress,   // Открытие разговора, которому принадлежит форма.
    _events: Subscription,          // Действия формы передаются исходному редактору.
}

/// Редактор одного открытого разговора. Текст живёт в дочернем поле.
pub(super) struct Composer {
    address: ConversationAddress, // Снимок адреса разговора на момент открытия.
    editor: Entity<Editor>,       // Многострочный ввод, выделение и версия текста.
    right_panel: Option<Entity<RightPanel>>, // Общий хост модальных окон редактора.
    dictation: dictation::DictationState, // Модель, запись и волновая дорожка композера.
    dictation_cancel_focus: FocusHandle, // Клавиатурный доступ к отмене активной диктовки.
    dictation_disclosure_focus: FocusHandle, // Клавиатурный доступ к раскрытию и сворачиванию записи.
    dictation_focus_scope: FocusHandle,      // Граница фокуса для горячих клавиш этого композера.
    _dictation_keystrokes: Option<Subscription>, // Перехватывает назначенные клавиши, если диктовка доступна.
    dictation_focus_out: Option<Subscription>, // Останавливает удержание при уходе фокуса из композера.
    dictation_activation: Option<Subscription>, // Останавливает удержание при деактивации окна.
    _dictation_modal: Option<Subscription>, // Отменяет удержание при открытии модального диалога.
    #[cfg(target_os = "macos")]
    _command_keys: Option<crate::platform::command_keys::CommandKeyObserver>, // Состояние сторон Command текущего окна.
    replies: Replies, // Отдельные ответы и цитаты текущего разговора.
    reply_thumbnail: Option<ReplyThumbnail>, // Показывает фото только из действующей истории.
    draft_runtime: Option<RuntimeClient>, // Рабочая запись есть у редактора штатного окна.
    draft_session: Option<DraftSession>, // Точная локальная версия открытого поля.
    early_draft_id: Option<Uuid>, // Явный UUID раннего открытия, если он задан.
    early_claim: Option<Uuid>, // Владелец временного снимка этого маршрута.
    local_draft_id: Option<(Uuid, u64)>, // UUID и версия локально показанного черновика.
    revalidate_dictation_draft: bool, // Вернувшийся редактор перепроверяет подтверждённый черновик.
    draft_topic: Option<Uuid>, // Последняя точная тема, к которой относился показанный ввод.
    plain_target: Option<PlainSendTarget>, // Проверенный тип провайдера открытого Markdown.
    destination: Destination, // Состояние проверки возможности отправки.
    edit: Option<ProtectedEdit>, // Правка защищённого сообщения до сохранения или отзыва.
    fragment_new_key: bool, // Нужен свежий локальный ключ только для следующей смешанной отправки.
    toolbar: Toolbar, // Кнопка раскрытия, команды и их клавиатурный фокус.
    reference_directory: ReferenceDirectory, // Состояние запроса справочника для @.
    time_insert: Option<TimeInsert>, // Открытая форма выбора местной даты и времени.
    media_popup: Option<MediaPopup>, // Открытая панель эмодзи и стикеров.
    media_focus: FocusHandle, // Постоянный фокус общей кнопки панели.
    attachment_upload: AttachmentState, // Карточки, передачи и права на очистку вложений.
    writing: Option<Writing>, // Текущая запись; None позволяет начать следующую.
    poll_dialog: Option<OpenPoll>, // Открытая форма и подписка на её действия.
    write_failure: Option<(u64, u64, WriteFailure)>, // Версии ввода и вкладок при отказе записи.
    _editor_observer: Subscription, // Обновляет доступность кнопки после редактирования.
    #[cfg(all(test, feature = "gpui-test"))]
    renders: usize, // Вызовы настоящего Render в проверках изоляции GPUI.
    _editor_submit: Subscription, // Связывает Enter с тем же действием, что и кнопку отправки.
    _editor_edit: Subscription, // Запрашивает правку со стрелки вверх в пустом редакторе.
    _editor_dictation_edit: Subscription, // Останавливает запись при ручном изменении текста.
    _editor_paste_image: Subscription, // Передаёт картинку из буфера в обычный upload.
    _editor_paste_files: Subscription, // Передаёт файлы, скопированные в системный буфер.
}

impl Composer {
    /// Подключает превью, если редактор открыли вместе с рабочей историей.
    pub(super) fn set_reply_thumbnail(
        &mut self,
        render: impl Fn(Uuid, Option<&Arc<ProtectedMessage>>, Palette, &mut App) -> Option<AnyElement>
        + 'static,
    ) {
        self.reply_thumbnail = Some(Box::new(render));
    }

    /// Использует язык владельца этого разговора для подписей редактора.
    fn language(&self, app: &App) -> Language {
        Preferences::read_for(app, &self.address.route.owner).language
    }

    /// Возвращает явную тему, если сервер подтвердил открытую нативную отправку.
    fn poll_topic(&self) -> Option<Uuid> {
        let topic = self.address.route.scope.topic_id?;
        let Destination::Ready {
            topic: checked,
            encrypted: false,
            ..
        } = self.destination
        else {
            return None;
        };
        let target = self.plain_target.as_ref()?;
        (checked == topic && target.topic_id() == topic && target.poll_allowed()).then_some(topic)
    }

    /// Показывает форму над исходным разговором и связывает её действия с композером.
    fn open_poll(&mut self, opener: FocusHandle, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(topic), Some(host)) = (self.poll_topic(), self.right_panel.clone()) else {
            return;
        };
        let address = self.address.clone();
        let mut dialog = None;
        host.update(cx, |panel, cx| {
            let opened = panel.open_conversation_modal(&address, opener, window, cx, |_, cx| {
                let view = cx.new(|cx| {
                    PollDialog::new(
                        address.route.scope.stream_id,
                        topic,
                        address.route.owner.clone(),
                        address.generation,
                        cx,
                    )
                });
                dialog = Some(view.clone());
                view
            });
            if opened && let Some(view) = &dialog {
                let dialog = view.downgrade();
                panel.set_modal_dismiss(move |app| {
                    dialog
                        .upgrade()
                        .is_none_or(|view| !view.read(app).is_pending())
                });
            }
        });
        let Some(dialog) = dialog else {
            return;
        };
        let weak_host = host.downgrade();
        let expected = address.clone();
        let events = cx.subscribe_in(
            &dialog,
            window,
            move |composer, view, event: &PollDialogEvent, window, cx| {
                let Some(host) = weak_host.upgrade() else {
                    return;
                };
                if composer.address != expected || !host.read(cx).modal_has_entity(view.entity_id())
                {
                    return;
                }
                match event {
                    PollDialogEvent::Submit { attempt, snapshot } => {
                        if composer.poll_topic() == Some(snapshot.topic_id())
                            && composer.address.route.scope.stream_id == snapshot.stream_id()
                        {
                            cx.emit(ComposerEvent::CreatePoll {
                                attempt: *attempt,
                                snapshot: snapshot.clone(),
                            });
                        } else {
                            view.update(cx, |view, cx| {
                                view.finish(*attempt, Err(SendError::InvalidInput), cx)
                            });
                        }
                    }
                    PollDialogEvent::Close => {
                        host.update(cx, |panel, cx| panel.close_modal(window, cx));
                        composer.poll_dialog = None;
                    }
                }
            },
        );
        self.poll_dialog = Some(OpenPoll {
            dialog: dialog.downgrade(),
            address,
            _events: events,
        });
    }

    /// Доставляет подтверждение только форме, которая всё ещё показана над разговором.
    pub(super) fn finish_poll(
        &mut self,
        attempt: Uuid,
        result: Result<(), SendError>,
        cx: &mut Context<Self>,
    ) {
        let Some(dialog) = self
            .poll_dialog
            .as_ref()
            .filter(|open| open.address == self.address)
            .and_then(|open| open.dialog.upgrade())
        else {
            return;
        };
        let Some(host) = &self.right_panel else {
            return;
        };
        if host.read(cx).modal_has_entity(dialog.entity_id()) {
            dialog.update(cx, |dialog, cx| dialog.finish(attempt, result, cx));
        }
    }

    /// Создаёт кнопку опроса только для проверенной темы с доступным модальным слоем.
    fn poll_button(
        &self,
        palette: Palette,
        language: Language,
        focus: &FocusHandle,
        cx: &Context<Self>,
    ) -> Option<gpui::Stateful<gpui::Div>> {
        self.poll_topic()?;
        self.right_panel.as_ref()?;
        let target = cx.entity().downgrade();
        let opener = focus.clone();
        Some(icon_button(
            "composer-create-poll",
            language.tr("desktop.messenger.poll.create"),
            (Icon::MailComposePoll, [24., 24.]),
            palette,
            focus,
            false,
            move |window, app| {
                let _ = target.update(app, |composer, cx| {
                    composer.open_poll(opener.clone(), window, cx)
                });
            },
        ))
    }

    /// Возвращает число сборок настоящего GPUI-представления для проверки изоляции.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(super) fn tested_render_count(&self) -> usize {
        self.renders
    }

    /// Переводит фокус на ввод, когда пользователь выбирает «Написать» в сведениях лички.
    pub(super) fn focus_editor(&self, window: &mut Window, app: &App) {
        if self.is_available() {
            self.editor_focus(app).focus(window);
        }
    }

    /// Возвращает цель редактора при обходе областей окна.
    pub(super) fn editor_focus(&self, app: &App) -> FocusHandle {
        if self.dictation.is_compact() {
            return self.dictation_disclosure_focus.clone();
        }
        self.editor.read(app).focus_handle(app)
    }

    /// Создаёт редактор и передаёт общий хост для подтверждения локальной модели.
    pub(super) fn new_with_panel(
        address: ConversationAddress,
        right_panel: Option<Entity<RightPanel>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = cx.new(|cx| {
            let mut editor = Editor::for_composer(cx);
            editor.set_reference_owner(address.route.owner.clone());
            editor
        });
        let dictation_enabled = super::dictation::ui_enabled(cx);
        let dictation_keystrokes = dictation_enabled.then(|| {
            let target = cx.entity().downgrade();
            cx.intercept_keystrokes(move |event, window, app| {
                if target
                    .update(app, |composer, cx| {
                        composer.dictation_ordinary_key(&event.keystroke, window, cx)
                    })
                    .unwrap_or(false)
                {
                    app.stop_propagation();
                }
            })
        });
        let observer = cx.observe(&editor, |composer, _, cx| {
            composer.finish_after_composition(cx);
            composer.persist_draft(cx);
            composer.load_mention_directory(cx);
            composer.validate_attachment_target(cx);
            cx.notify();
        });
        let dictation_modal = right_panel
            .as_ref()
            .filter(|_| dictation_enabled)
            .map(|panel| {
                cx.observe(panel, |composer, panel, cx| {
                    if panel.read(cx).has_modal() {
                        composer.cancel_held_dictation(cx);
                    }
                })
            });
        let submit = cx.subscribe(&editor, |composer, _, _: &SubmitRequested, cx| {
            composer.submit(cx);
        });
        let edit = cx.subscribe(&editor, |composer, _, _: &EditPreviousRequested, cx| {
            if (composer.can_edit_protected() || composer.fragment_edit_topic().is_some())
                && composer.edit.is_none()
            {
                cx.emit(ComposerEvent::EditPrevious);
            }
        });
        let paste = cx.subscribe(&editor, |composer, _, image: &PasteImageRequested, cx| {
            composer.paste_attachment(image.0.clone(), cx);
        });
        let paste_files = cx.subscribe(
            &editor,
            |composer, editor, files: &PasteFilesRequested, cx| {
                if composer.can_drop_attachments(cx) {
                    composer.drop_attachments(&files.paths, cx);
                } else if let Some(text) = &files.text {
                    editor.update(cx, |editor, cx| editor.paste_clipboard_text(text, cx));
                }
            },
        );
        let dictation_edit = cx.subscribe(&editor, |composer, _, _: &DictationEdited, _| {
            composer.dictation.editor_changed();
        });
        cx.on_release(|composer, app| composer.release_attachments(app))
            .detach();
        Self {
            address,
            editor,
            right_panel,
            dictation: dictation::DictationState::default(),
            dictation_cancel_focus: cx.focus_handle(),
            dictation_disclosure_focus: cx.focus_handle(),
            dictation_focus_scope: cx.focus_handle(),
            _dictation_keystrokes: dictation_keystrokes,
            dictation_focus_out: None,
            dictation_activation: None,
            _dictation_modal: dictation_modal,
            #[cfg(target_os = "macos")]
            _command_keys: None,
            replies: Replies::default(),
            reply_thumbnail: None,
            draft_runtime: None,
            draft_session: None,
            early_draft_id: None,
            early_claim: None,
            local_draft_id: None,
            revalidate_dictation_draft: false,
            draft_topic: None,
            plain_target: None,
            destination: Destination::Unchecked,
            edit: None,
            fragment_new_key: false,
            toolbar: Toolbar::new(cx),
            reference_directory: ReferenceDirectory::default(),
            time_insert: None,
            media_popup: None,
            media_focus: cx.focus_handle(),
            attachment_upload: AttachmentState::default(),
            writing: None,
            poll_dialog: None,
            write_failure: None,
            _editor_observer: observer,
            _editor_submit: submit,
            _editor_edit: edit,
            _editor_dictation_edit: dictation_edit,
            _editor_paste_image: paste,
            _editor_paste_files: paste_files,
            #[cfg(all(test, feature = "gpui-test"))]
            renders: 0,
        }
    }

    /// Передаёт редактору доступ к локальным черновикам штатного профиля.
    pub(super) fn attach_drafts(&mut self, runtime: RuntimeClient) {
        self.draft_runtime = Some(runtime);
    }

    /// Читает содержимое поля для проверок интеграции через окно.
    #[cfg(all(test, feature = "gpui-test"))]
    pub fn draft<'a>(&self, app: &'a App) -> &'a str {
        self.editor.read(app).text()
    }

    /// Возвращает разрешённую тему и признак отказа для текущего текста в сквозном тесте.
    #[cfg(all(test, feature = "gpui-test"))]
    pub fn tested_send_state(&self, app: &App) -> (Option<Uuid>, bool) {
        let topic = match self.destination {
            Destination::Ready { topic, .. } => Some(topic),
            _ => None,
        };
        (topic, self.current_write_failure(app).is_some())
    }

    /// Даёт тесту доступ к системному обработчику ввода рабочего поля.
    #[cfg(all(test, feature = "gpui-test"))]
    pub fn editor(&self) -> Entity<Editor> {
        self.editor.clone()
    }

    /// Проверяет, осталась ли правка открыта после подтверждения или смены версии.
    #[cfg(all(test, feature = "gpui-test"))]
    pub fn tested_edit_active(&self) -> bool {
        self.edit.is_some()
    }

    /// Возвращает причину завершённой проверки, если отправка заблокирована.
    pub(super) fn destination_error(&self) -> Option<DestinationError> {
        match self.destination {
            Destination::Unavailable(error) => Some(error),
            _ => None,
        }
    }

    /// Проверяет доступность редактора в обычном или защищённом режиме.
    pub(super) fn is_available(&self) -> bool {
        matches!(self.destination, Destination::Ready { .. })
            && (!matches!(
                self.destination,
                Destination::Ready {
                    encrypted: true,
                    ..
                }
            ) || self.replies.protected_current())
    }

    /// Возвращает точную тему, которой уже разрешена защищённая отправка.
    pub(super) fn protected_send_topic(&self) -> Option<Uuid> {
        match self.destination {
            Destination::Ready {
                topic,
                encrypted: true,
                ..
            } => Some(topic),
            _ => None,
        }
    }

    /// Возвращает точную тему, которой уже разрешена обычная отправка.
    pub(super) fn plain_send_topic(&self) -> Option<Uuid> {
        match self.destination {
            Destination::Ready {
                topic,
                encrypted: false,
                ..
            } => Some(topic),
            _ => None,
        }
    }

    /// Помнит подтверждённый защищённый режим и тогда, когда не найден ключ для новой отправки.
    pub(super) fn known_protected_destination(&self) -> bool {
        self.protected_send_topic().is_some()
            || matches!(
                self.destination,
                Destination::Unavailable(DestinationError::KeyUnavailable)
            )
    }

    /// Проверяет, что экран разрешил защищённую запись в этой теме.
    pub(super) fn can_edit_protected(&self) -> bool {
        self.writing.is_none()
            && matches!(
                self.destination,
                Destination::Ready {
                    encrypted: true,
                    ..
                }
            )
    }

    /// Начинает правку с точного снимка строки и сохраняет незаконченный ввод до возврата.
    pub(super) fn open_protected_edit(
        &mut self,
        expected: HistoryMessage,
        access: std::sync::Arc<ProtectedMessage>,
        media_access: Option<MediaAccess>,
        cx: &mut Context<Self>,
    ) {
        if !self.can_edit_protected() || self.edit.is_some() {
            return;
        }
        let Some(text) = access.with_body(|text| zeroize::Zeroizing::new(text.to_owned())) else {
            return;
        };
        self.discard_attachments(cx);
        let draft = zeroize::Zeroizing::new(self.editor.read(cx).text().to_owned());
        self.edit = Some(ProtectedEdit {
            expected,
            access: EditAccess::Whole(access.clone()),
            draft,
            draft_replies: None,
            _watch: None,
        });
        let text = zeroize::Zeroizing::new(self.open_attachment_edit(&text, cx));
        self.editor.update(cx, |editor, cx| {
            editor.show_protected_edit(&text, EditAccess::Whole(access), cx);
        });
        if let Some(access) = media_access {
            self.load_attachment_edit_previews(access, cx);
        }
        cx.notify();
    }

    /// Возвращает исходный ввод и закрывает правку при отмене или отзыве.
    pub(super) fn cancel_protected_edit(&mut self, message: Option<Uuid>, cx: &mut Context<Self>) {
        if message.is_some_and(|id| self.edit.as_ref().is_none_or(|edit| edit.expected.id != id)) {
            return;
        }
        if self.edit.is_some() {
            self.discard_attachments(cx);
        }
        if let Some(edit) = self.edit.take() {
            if let Some(replies) = edit.draft_replies {
                self.replies = replies;
            }
            self.editor.update(cx, |editor, cx| {
                editor.finish_protected_edit(cx);
                editor.show_reply(&edit.draft, cx);
            });
            self.write_failure = None;
            cx.notify();
        }
    }

    /// Закрывает отозванную правку и обновляет незавершённую проверку защищённой цели.
    pub(super) fn refresh_encrypted_destination(
        &mut self,
        source: &SendSource,
        cx: &mut Context<Self>,
    ) {
        if self
            .edit
            .as_ref()
            .is_some_and(|edit| !edit.access.current())
        {
            self.cancel_protected_edit(None, cx);
        }
        if matches!(
            self.destination,
            Destination::Checking(_) | Destination::Unavailable(DestinationError::KeyUnavailable)
        ) {
            self.destination = Destination::Unchecked;
            self.check_destination(source, cx);
        }
    }

    /// Возвращает подтверждение цели, пока она использует защищённую отправку.
    pub(super) fn encrypted_destination_check(&self) -> Option<Uuid> {
        match self.destination {
            Destination::Ready {
                encrypted: true,
                check_id,
                ..
            } => Some(check_id),
            _ => None,
        }
    }

    /// Закрывает прежнюю цель после подтверждённой потери всех локальных ключей.
    pub(super) fn lose_encrypted_destination(&mut self, check_id: Uuid, cx: &mut Context<Self>) {
        if self.encrypted_destination_check() == Some(check_id) {
            self.reset_destination(
                Destination::Unavailable(DestinationError::KeyUnavailable),
                cx,
            );
        }
    }

    /// Убирает разрешение на отправку, пока история проходит повторную проверку.
    pub fn invalidate_destination(&mut self, cx: &mut Context<Self>) {
        self.reset_destination(Destination::Unchecked, cx);
    }

    /// Сохраняет ввод и снимает разрешения и передачи прежней цели.
    fn reset_destination(&mut self, destination: Destination, cx: &mut Context<Self>) {
        // Сохраняем текущий снимок, чтобы вернуть ввод после подтверждения области.
        self.persist_draft(cx);
        self.discard_new_attachments(cx);
        self.plain_target = None;
        self.destination = destination;
        self.editor
            .update(cx, |editor, cx| editor.set_reference_suggestions(false, cx));
        self.time_insert = None;
        self.media_popup = None;
        cx.emit(ComposerEvent::DestinationChanged);
        cx.notify();
    }

    /// Перепривязывает редактор к новому открытию того же чата, сохраняя ввод и обработку.
    pub(super) fn reopen_for_dictation(
        &mut self,
        address: ConversationAddress,
        cx: &mut Context<Self>,
    ) {
        self.address = address;
        self.destination = Destination::Unchecked;
        self.revalidate_dictation_draft = true;
        self.resume_dictation();
        self.media_popup = None;
        self.time_insert = None;
        self.editor
            .update(cx, |editor, cx| editor.set_reference_suggestions(false, cx));
    }

    /// Запрашивает тему после подтверждения доступа к истории. Повторные кадры не запускают запрос.
    pub fn check_destination(&mut self, source: &SendSource, cx: &mut Context<Self>) {
        if !matches!(self.destination, Destination::Unchecked) {
            return;
        }
        let op_id = Uuid::new_v4();
        self.destination = Destination::Checking(op_id);
        let address = self.address.clone();
        let resolve = source.resolve.clone();
        let editor = self.editor.read(cx);
        let stamp = (editor.version(), self.replies.revision);
        log::debug!(
            "gpui_send op_id={op_id} event=destination_requested stream_id={} generation={} revision={}",
            address.route.scope.stream_id,
            address.generation.0,
            address.revision.0,
        );
        cx.spawn(async move |editor, cx| {
            let reply = resolve(address, op_id).await;
            let _ = editor.update(cx, |editor, cx| {
                editor.finish_destination(op_id, stamp, reply, cx);
            });
        })
        .detach();
        cx.notify();
    }

    /// Применяет разрешение только для текущего адреса и действующей проверки.
    fn finish_destination(
        &mut self,
        op_id: Uuid,
        stamp: (u64, u64),
        reply: ConversationReply<Result<ResolvedDestination, DestinationError>>,
        cx: &mut Context<Self>,
    ) {
        if !matches!(self.destination, Destination::Checking(current) if current == op_id)
            || reply.address != self.address
        {
            log::debug!("gpui_send op_id={op_id} event=destination_ignored");
            return;
        }
        self.destination = match reply.value {
            Ok(resolved) => {
                let topic = resolved.topic;
                self.plain_target = resolved.plain_target;
                if resolved.encrypted && self.draft_topic.is_some() {
                    self.revoke_draft(cx);
                }
                if let Some((access, saved)) = resolved.draft {
                    if !std::mem::take(&mut self.revalidate_dictation_draft)
                        || !self.keep_dictation_draft(&access, cx)
                    {
                        self.hydrate_draft(access, saved, resolved.restored_protected, stamp, cx);
                    }
                    self.draft_topic = Some(topic);
                }
                if resolved.closed {
                    Destination::Unavailable(DestinationError::TopicClosed)
                } else {
                    Destination::Ready {
                        topic,
                        encrypted: resolved.encrypted,
                        check_id: op_id,
                    }
                }
            }
            Err(error) => {
                self.plain_target = None;
                if matches!(
                    error,
                    DestinationError::EncryptionUnavailable
                        | DestinationError::AccessLost
                        | DestinationError::KeyUnavailable
                ) && self.draft_topic.is_some()
                {
                    self.revoke_draft(cx);
                }
                Destination::Unavailable(error)
            }
        };
        self.editor.update(cx, |editor, cx| {
            editor.set_reference_suggestions(
                matches!(
                    self.destination,
                    Destination::Ready {
                        encrypted: false,
                        ..
                    }
                ),
                cx,
            );
        });
        cx.emit(ComposerEvent::DestinationChanged);
        log::debug!(
            "gpui_send op_id={op_id} event=destination_finished available={}",
            matches!(self.destination, Destination::Ready { .. }),
        );
        cx.notify();
    }

    /// Повторяет только завершившуюся неудачную проверку.
    pub fn retry_destination(&mut self, source: &SendSource, cx: &mut Context<Self>) {
        if matches!(self.destination, Destination::Unavailable(_)) {
            self.invalidate_destination(cx);
            self.check_destination(source, cx);
        }
    }

    /// Проверяет, доступно ли действие для показанного текста.
    fn can_send(&self, app: &App) -> bool {
        let editor = self.editor.read(app);
        let dictation_live = self.dictation.blocks_submission();
        let markdown = self.submission_markdown(editor.text());
        let marked =
            workspace_core::messenger::encryption::fragments::has_protected_draft(&markdown);
        let markers_supported = !marked
            || self.protected_send_topic().is_some()
            || self.plain_target.as_ref().is_some_and(|target| {
                target.fragments_allowed()
                    || (target.literal_markers_allowed()
                        && self
                            .draft_session
                            .as_ref()
                            .is_none_or(|session| !session.protected))
            });
        matches!(self.destination, Destination::Ready { .. })
            && !dictation_live
            && markers_supported
            && self.edit.as_ref().is_none_or(|edit| edit.access.current())
            && self.writing.is_none()
            && !self.attachment_upload.pending()
            && !editor.composing()
            && !contains_sticker_image(editor.text())
            && (self.replies.has_answer(editor.text()) || self.has_ready_attachments())
            && !over_limit(&self.attachment_markdown(&markdown))
    }

    /// Блокирует повторное нажатие и передаёт экрану прежний текст и адрес.
    fn submit(&mut self, cx: &mut Context<Self>) {
        let Destination::Ready {
            topic,
            check_id,
            encrypted,
        } = self.destination
        else {
            return;
        };
        if !self.can_send(cx) {
            return;
        }
        let editor = self.editor.read(cx);
        let attempt = Attempt {
            op_id: Uuid::new_v4(),
            version: editor.version(),
            replies_version: self.replies.revision,
            destination_check: check_id,
            preserve_draft: false,
        };
        let draft = if encrypted || self.edit.is_some() {
            None
        } else {
            self.prepare_draft_send(attempt.op_id, cx)
        };
        let editor = self.editor.read(cx);
        let markdown = self.attachment_markdown(&self.submission_markdown(editor.text()));
        let submission = Submission {
            draft,
            address: self.address.clone(),
            attempt,
            topic,
            encrypted,
            fragment_new_key: (self
                .plain_target
                .as_ref()
                .is_some_and(PlainSendTarget::fragments_allowed)
                && workspace_core::messenger::encryption::fragments::has_protected_draft(
                    &markdown,
                ))
            .then_some(self.fragment_new_key),
            edit: self.edit.as_ref().map(|edit| edit.expected.clone()),
            fragment_edit: self.edit.as_ref().and_then(|edit| edit.access.fragments()),
            markdown,
            quote_sources: self.replies.sources(),
            protected_sources: self.replies.protected_sources(),
        };
        self.start_submission(submission, cx);
    }

    /// Освобождает поле новой отправки сразу, удерживая прежний ввод до записи очереди.
    fn start_submission(&mut self, submission: Submission, cx: &mut Context<Self>) {
        let attempt = submission.attempt;
        if !attempt.preserve_draft {
            self.begin_attachment_submission(attempt.op_id, cx);
        }
        let draft = (!attempt.preserve_draft && submission.edit.is_none()).then(|| {
            let draft = SendingDraft {
                text: zeroize::Zeroizing::new(self.editor.read(cx).text().to_owned()),
                replies: self.replies.take_for_send(),
                fragment_new_key: std::mem::take(&mut self.fragment_new_key),
            };
            self.editor.update(cx, Editor::clear);
            self.mark_draft_cleared_for_send(cx);
            draft
        });
        let cleared = draft.is_some();
        self.writing = Some(Writing {
            attempt,
            draft,
            deferred: None,
        });
        self.editor
            .update(cx, |editor, cx| editor.set_text_menu_busy(true, cx));
        self.write_failure = None;
        log::debug!(
            "gpui_send op_id={} event=submit stream_id={} topic_id={} generation={} revision={} preserve_draft={} cleared={cleared}",
            attempt.op_id,
            self.address.route.scope.stream_id,
            submission.topic,
            self.address.generation.0,
            self.address.revision.0,
            attempt.preserve_draft,
        );
        cx.emit(ComposerEvent::Send(Box::new(submission)));
        cx.notify();
    }

    /// Проверяет, что отложенное действие редактора ещё может поставить текст в очередь.
    pub fn accepts(&self, submission: &Submission) -> bool {
        self.address == submission.address
            && self
                .writing
                .as_ref()
                .is_some_and(|writing| writing.attempt == submission.attempt)
            && matches!(
                self.destination,
                Destination::Ready { topic, check_id, encrypted }
                    if topic == submission.topic && encrypted == submission.encrypted && check_id == submission.attempt.destination_check
            )
    }

    /// Завершает отложенный возврат текста после подтверждения системной композиции.
    fn finish_after_composition(&mut self, cx: &mut Context<Self>) {
        if !self.editor.read(cx).composing()
            && let Some(writing) = &self.writing
            && let Some(outcome) = writing.deferred
        {
            self.finish(writing.attempt, outcome, cx);
        }
    }

    /// Завершает запись. Успех оставляет новый ввод, а отказ возвращает исходный снимок.
    pub fn finish(&mut self, attempt: Attempt, outcome: QueueWriteOutcome, cx: &mut Context<Self>) {
        let Some(writing) = &mut self.writing else {
            return;
        };
        if writing.attempt != attempt {
            return;
        }
        let saved = matches!(outcome, QueueWriteOutcome::Saved(_));
        if !saved && writing.draft.is_some() && self.editor.read(cx).composing() {
            writing.deferred = Some(outcome);
            return;
        }
        let writing = self.writing.take().expect("запись проверена");
        self.editor
            .update(cx, |editor, cx| editor.set_text_menu_busy(false, cx));
        let editor = self.editor.read(cx);
        let same_version = editor.version() == attempt.version
            && self.replies.revision == attempt.replies_version
            && !editor.composing();
        let restored = !saved && writing.draft.is_some();
        if let Some(draft) = writing.draft.filter(|_| !saved) {
            self.fragment_new_key |= draft.fragment_new_key;
            if self
                .replies
                .restore_after_failed_send(draft.replies, &draft.text)
            {
                self.editor
                    .update(cx, |editor, cx| editor.prepend_failed_send(&draft.text, cx));
            }
        }
        if !attempt.preserve_draft {
            self.finish_attachment_submission(
                attempt.op_id,
                saved || matches!(outcome, QueueWriteOutcome::Edited),
                matches!(
                    outcome,
                    QueueWriteOutcome::EditFailed { uncertain: true }
                        | QueueWriteOutcome::StaleEdit
                ),
                cx,
            );
        }
        let stamp = self.draft_stamp(cx);
        match outcome {
            QueueWriteOutcome::Edited => self.cancel_protected_edit(None, cx),
            QueueWriteOutcome::StaleEdit => self.cancel_protected_edit(None, cx),
            QueueWriteOutcome::EditFailed { .. } if same_version => {
                self.write_failure =
                    Some((attempt.version, attempt.replies_version, WriteFailure::Edit));
            }
            QueueWriteOutcome::WriteFailed
                if restored || same_version || attempt.preserve_draft =>
            {
                self.write_failure = Some((stamp.0, stamp.1, WriteFailure::Queue));
            }
            QueueWriteOutcome::QuoteUnavailable(error) if restored || same_version => {
                self.write_failure = Some((stamp.0, stamp.1, WriteFailure::Quote(error)));
            }
            QueueWriteOutcome::DestinationUnavailable(error)
                if matches!(
                    self.destination,
                    Destination::Ready { check_id, .. } if check_id == attempt.destination_check
                ) =>
            {
                self.destination = Destination::Unavailable(error);
                self.editor
                    .update(cx, |editor, cx| editor.set_reference_suggestions(false, cx));
                cx.emit(ComposerEvent::DestinationChanged);
            }
            _ => {}
        }
        if restored {
            self.persist_draft(cx);
        }
        log::debug!(
            "gpui_send op_id={} event=draft_finished saved={saved} restored={restored}",
            attempt.op_id,
        );
        cx.notify();
    }

    /// Показывает ошибку только пока текст и сессия ответа соответствуют отклонённой попытке.
    fn current_write_failure(&self, app: &App) -> Option<WriteFailure> {
        let (version, replies_version, failure) = self.write_failure?;
        (version == self.editor.read(app).version() && replies_version == self.replies.revision)
            .then_some(failure)
    }
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Render for Composer {
    /// Показывает поле, доступность отправки и причину, если сохранить текст не получилось.
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dictation_enabled = super::dictation::ui_enabled(cx);
        if dictation_enabled && self.dictation_focus_out.is_none() {
            let scope = self.dictation_focus_scope.clone();
            self.dictation_focus_out =
                Some(cx.on_focus_out(&scope, window, |composer, _, _, cx| {
                    composer.cancel_held_dictation(cx);
                }));
            self.dictation_activation = Some(cx.observe_window_activation(
                window,
                |composer, window, cx| {
                    if !window.is_window_active() {
                        #[cfg(target_os = "macos")]
                        composer.dictation_command_keys_changed(
                            crate::platform::command_keys::CommandKeyState::default(),
                            window,
                            cx,
                        );
                        composer.cancel_held_dictation(cx);
                    }
                },
            ));
            #[cfg(target_os = "macos")]
            let mut async_window = window.to_async(cx);
            #[cfg(target_os = "macos")]
            let target = cx.entity().downgrade();
            #[cfg(target_os = "macos")]
            {
                self._command_keys =
                    super::platform_window::install_command_key_observer(window, move |state| {
                        let _ = async_window.update(|window, app| {
                            let _ = target.update(app, |composer, cx| {
                                composer.dictation_command_keys_changed(state, window, cx);
                            });
                        });
                    });
            }
        }
        #[cfg(all(test, feature = "gpui-test"))]
        {
            self.renders += 1;
        }

        let palette = Palette::for_window(window, cx);
        let locale = self.language(cx);
        let editor = self.editor.read(cx);
        let compact_recording = self.dictation.is_compact();
        let expanded = ToolbarPreferences::expanded(cx) && !compact_recording;
        let transcript_expanded = self.dictation.transcript_expanded();
        let can_format = editor.can_format();
        if let Some(picker) = &self.time_insert
            && (!expanded
                || !can_format
                || !self.is_available()
                || picker.editor_version != editor.version())
        {
            let picker_focused = picker.region.contains_focused(window, cx);
            self.time_insert = None;
            if picker_focused {
                self.focus_editor(window, cx);
            }
        }
        let too_long =
            over_limit(&self.attachment_markdown(&self.submission_markdown(editor.text())));
        let embedded_sticker = contains_sticker_image(editor.text());
        let write_failure = self.current_write_failure(cx);
        let explanation = if too_long {
            Some(locale.tr("composer.messageTooLong"))
        } else if embedded_sticker {
            Some(locale.tr("desktop.messenger.composer.sendStickerSeparately"))
        } else {
            write_failure.map(|failure| failure.text(locale))
        };
        let appearance = if too_long || embedded_sticker || write_failure.is_some() {
            FieldAppearance::Invalid
        } else if self.editor.focus_handle(cx).is_focused(window) {
            FieldAppearance::Focused
        } else {
            FieldAppearance::Normal
        };
        let saving = self
            .writing
            .as_ref()
            .is_some_and(|writing| writing.draft.is_none());
        let mut send = Button::new("conversation-send", "");
        send.appearance = ButtonAppearance::Primary;
        send.disabled = !self.can_send(cx);
        let mut send_palette = palette;
        send_palette.accent = rgb(0xff8438).into();
        send_palette.on_accent = rgb(0x1b1b1d).into();
        let send_disabled = send.disabled;
        let send_icon = if saving {
            Icon::Pending.element(px(20.), palette.text_secondary)
        } else {
            Icon::Send.element(
                px(COMPOSER_ACTION_ICON_SIZE),
                if send_disabled {
                    palette.disabled
                } else {
                    rgb(0x1b1b1d).into()
                },
            )
        };
        let target = cx.entity().downgrade();
        let edit_target = target.clone();
        let [file, time, fragment, poll_focus, dictation_focus] = self.toolbar.extra_focus();
        let dictation_button = dictation_enabled.then(|| {
            self.dictation.button(
                self.right_panel.clone(),
                palette,
                locale,
                Some(dictation_focus),
                cx,
            )
        });
        let dictation_cancel = (dictation_enabled && self.has_active_dictation())
            .then(|| self.dictation_cancel_button(palette, locale, cx));
        let media_button = (!compact_recording && self.draft_runtime.is_some())
            .then(|| self.media_button(palette, locale, cx));
        let poll_button = (!compact_recording)
            .then(|| self.poll_button(palette, locale, &poll_focus, cx))
            .flatten();
        // Панель форматирования заканчивается у поля, поэтому учитываем только видимые кнопки.
        let actions_width = SEND_SIZE
            + dictation_button
                .as_ref()
                .map_or(px(0.), |_| SEND_SIZE + ACTION_GAP)
            + dictation_cancel
                .as_ref()
                .map_or(px(0.), |_| SEND_SIZE + ACTION_GAP)
            + media_button
                .as_ref()
                .map_or(px(0.), |_| ICON_BUTTON_SIZE + ACTION_GAP)
            + poll_button
                .as_ref()
                .map_or(px(0.), |_| ICON_BUTTON_SIZE + ACTION_GAP);
        let toolbar = expanded.then(|| {
            let extras = ToolbarExtras {
                file: self.attachment_button(palette, locale, &file, cx),
                time: self.time_button(palette, locale, can_format, &time, cx),
                fragment: self.fragment_toolbar(palette, locale, can_format, &fragment, cx),
            };
            self.toolbar
                .row(palette, can_format, locale, extras, window, cx)
        });
        let compact_attachment = (!expanded && !compact_recording)
            .then(|| self.attachment_button(palette, locale, &file, cx))
            .flatten();
        let waveform = self
            .dictation
            .waveform_element(Preferences::animations_enabled(cx));
        let dictation_error = self.dictation.error(palette, locale);
        let editor_surface = div()
            .flex()
            .flex_col()
            .min_w_0()
            .children((!compact_recording).then(|| {
                if transcript_expanded {
                    div()
                        .id("composer-dictation-transcript")
                        .min_w_0()
                        .child(self.editor.clone())
                        .debug_selector(|| "composer-dictation-transcript".into())
                        .into_any_element()
                } else {
                    self.editor.clone().into_any_element()
                }
            }))
            .children(
                waveform.map(|waveform| self.dictation_disclosure(palette, locale, waveform, cx)),
            );
        let drop_zone = div()
            .id("composer-inline-attachment-drop-zone")
            .min_w_0()
            .flex_1()
            .on_drop(cx.listener(|composer, drag: &AttachmentDrag, window, cx| {
                if drag.composer == cx.entity_id() {
                    composer.insert_inline_attachment(drag.id, window.mouse_position(), cx);
                    composer.focus_editor(window, cx);
                }
            }))
            .child(editor_surface);
        let input = div().flex().items_end().w_full().min_w_0().child(
            div()
                .flex()
                .items_end()
                .min_w_0()
                .flex_1()
                .gap(px(8.))
                // Переключатель и вложение слева; Tab из истории сразу входит в поле.
                .flex_row_reverse()
                .child(drop_zone)
                .children(compact_attachment.map(|button| button.mb(px(4.) - CONTROL_BORDER)))
                .children((!expanded && !compact_recording).then(|| {
                    self.toolbar
                        .toggle(false, palette, locale, cx)
                        .mb(px(4.) - CONTROL_BORDER)
                })),
        );
        // Сетка сначала задаёт общую ширину поля и пояснения. От неё зависит высота переносов.
        // Явная ширина нужна и при отдельной раскладке композера из кэша GPUI.
        let root = div().when(dictation_enabled, |root| {
            root.track_focus(&self.dictation_focus_scope)
                .on_modifiers_changed(cx.listener(
                    |composer, event: &gpui::ModifiersChangedEvent, window, cx| {
                        composer.dictation_modifiers_changed(event.modifiers, window, cx);
                    },
                ))
                .capture_key_up(
                    cx.listener(|composer, event: &gpui::KeyUpEvent, window, cx| {
                        composer.dictation_key_released(&event.keystroke, window, cx);
                    }),
                )
        });
        root.id("conversation-composer-drop-zone")
            .grid()
            .grid_cols(1)
            .relative()
            .flex_none()
            .w_full()
            .min_w_0()
            .gap(px(4.))
            .p(COMPOSER_OUTER_INSET)
            .rounded(SURFACE_RADIUS)
            .bg(palette.surface)
            .debug_selector(|| "conversation-composer".into())
            .when(self.can_drop_attachments(cx), |composer| {
                composer
                    .drag_over::<gpui::ExternalPaths>(move |style, _, _, _| {
                        style.bg(palette.accent_soft)
                    })
                    .on_drop(cx.listener(|composer, paths: &gpui::ExternalPaths, _, cx| {
                        composer.drop_attachments(paths.paths(), cx);
                    }))
            })
            .children(self.edit.as_ref().map(|_| {
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(label(
                        palette,
                        TextRole::Caption,
                        locale.tr("desktop.messenger.composer.editingMessage"),
                    ))
                    .child(
                        Button::new("cancel-protected-edit", locale.tr("message.cancelEdit"))
                            .render(palette, None, move |_, cx| {
                                let _ = edit_target.update(cx, |composer, cx| {
                                    composer.cancel_protected_edit(None, cx)
                                });
                            })
                            .debug_selector(|| "cancel-protected-edit".into()),
                    )
            }))
            .children(self.fragment_key_option(palette, locale, cx))
            .children(self.attachments_panel(palette, locale, window, cx))
            .children(self.render_replies(palette, window, cx))
            .children(dictation_error)
            .child(
                div()
                    .flex()
                    .w_full()
                    .min_w_0()
                    .items_end()
                    .gap(FIELD_ACTION_GAP)
                    .p(COMPOSER_INSET)
                    .rounded(SURFACE_RADIUS)
                    .bg(rgb(COMPOSER_FIELD_BACKGROUND))
                    .debug_selector(|| "composer-inner-field-surface".into())
                    .child(
                        field(composer_field_palette(palette), appearance, input)
                            .bg(rgb(COMPOSER_FIELD_BACKGROUND))
                            .text_color(rgb(0xffffff))
                            .border_color(rgb(composer_field_border_color(appearance)))
                            .px(if expanded { px(20.) } else { COMPOSER_INSET } - CONTROL_BORDER)
                            .min_h(SEND_SIZE)
                            .flex_1()
                            .min_w_0()
                            .debug_selector(|| "conversation-composer-field".into())
                            .rounded(SURFACE_RADIUS),
                    )
                    .child(
                        div()
                            .flex()
                            .items_end()
                            .gap(ACTION_GAP)
                            .flex_none()
                            .children(media_button)
                            .children(poll_button)
                            .children(dictation_cancel)
                            .children(dictation_button)
                            .child(
                                send.render(send_palette, None, move |window, app| {
                                    let _ = target.update(app, |composer, cx| {
                                        window.focus(&composer.editor.focus_handle(cx));
                                        composer.submit(cx);
                                    });
                                })
                                .size(SEND_SIZE)
                                .flex_none()
                                .p(px(0.))
                                .rounded(SURFACE_RADIUS)
                                .when(saving, |button| button.bg(palette.accent_soft))
                                .child(send_icon)
                                .tooltip(move |_, app| {
                                    app.new(|_| SendTooltip {
                                        palette,
                                        text: if saving {
                                            locale.tr("desktop.messenger.composer.savingMessage")
                                        } else {
                                            locale.tr("desktop.messenger.composer.sendWithEnter")
                                        }
                                        .into(),
                                    })
                                    .into()
                                })
                                .debug_selector(|| "conversation-send".into()),
                            ),
                    ),
            )
            .children(toolbar.map(|row| {
                div()
                    .w_full()
                    .min_w_0()
                    .pl(COMPOSER_INSET)
                    .pr(COMPOSER_INSET + FIELD_ACTION_GAP + actions_width)
                    .child(row)
            }))
            .children(
                self.render_time_picker(palette, locale, window, cx)
                    .into_iter()
                    .flatten(),
            )
            .children(
                self.render_media_picker(palette, window, cx)
                    .into_iter()
                    .flatten(),
            )
            .when_some(explanation, |view, text| {
                view.child(
                    label(palette, TextRole::Caption, text)
                        .text_color(palette.danger)
                        .debug_selector(|| "conversation-send-explanation".into()),
                )
            })
    }
}

/// Подпись компактной кнопки отправки, видимая при наведении.
struct SendTooltip {
    palette: Palette,   // Цвета текущей темы окна.
    text: SharedString, // Действие с клавишей или состояние текущей записи.
}

impl Render for SendTooltip {
    /// Рисует подсказку теми же цветами и размером текста, что и редактор.
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        label(self.palette, TextRole::Caption, self.text.clone())
            .px_2()
            .py_1()
            .rounded(SURFACE_RADIUS)
            .bg(self.palette.surface)
            .border_1()
            .border_color(self.palette.border)
            .shadow_md()
    }
}

/// Проверяет лимит попытки сразу в окне. Core независимо проверяет его при записи.
fn over_limit(text: &str) -> bool {
    text.chars().take(MAX_MESSAGE_CHARS + 1).count() > MAX_MESSAGE_CHARS
}

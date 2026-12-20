//! Проверяет ввод, геометрию редактора и отправку через рабочий экран разговора.

use std::{
    sync::{Arc, mpsc},
    time::{Duration, Instant},
};

use gpui::{
    ClipboardItem, EntityInputHandler, Focusable, KeyDownEvent, KeyUpEvent, Keystroke, ListOffset,
    Modifiers, MouseButton, ScrollDelta, ScrollWheelEvent, TestAppContext, TouchPhase,
    VisualTestContext, point, px, rgb, size,
};
use workspace_core::{
    context::{AccountId, OwnerContext, SessionGeneration},
    storage::{
        DeliveryStatus, HistoryMessage, HistoryMetadata, HistoryTime, MessageBody, PreparedSend,
    },
};

use crate::gpui_client::{
    composer::{DestinationError, Editor, composer_field_border_color, composer_field_palette},
    contracts::{ChatRoute, ConversationReply, NavigationRevision},
};

use super::*;

#[path = "quote_tests.rs"]
mod quote_tests;

#[path = "../history/stability.rs"]
mod stability;

#[path = "tests/toolbar.rs"]
mod toolbar;

#[path = "tests/local_composer.rs"]
mod local_composer;

#[path = "tests/dictation_ui.rs"]
mod dictation_ui;

const MESSAGE: Uuid = Uuid::from_u128(2001);
const TOPIC: Uuid = Uuid::from_u128(2002);

/// Показывает подтверждённое тело poll через штатный бабл истории.
#[gpui::test]
fn native_poll_message_uses_poll_bubble_in_history(cx: &mut TestAppContext) {
    let (_view, ui, requests) = start(cx);
    let message = HistoryMessage {
        id: Uuid::from_u128(2099),
        stream_id: Uuid::from_u128(1000),
        topic_id: TOPIC,
        body: MessageBody::Poll(serde_json::json!({
            "kind": "poll",
            "questions": [{
                "uuid": "00000000-0000-0000-0000-000000002101",
                "text": "Когда созвон?",
                "options": [
                    {"uuid": "00000000-0000-0000-0000-000000002102", "text": "Утром"},
                    {"uuid": "00000000-0000-0000-0000-000000002103", "text": "Вечером"}
                ]
            }],
            "multiple_answers": false,
            "is_anonymous": true,
            "_poll_state": {
                "voter_count": 1,
                "questions": [{"voter_count": 1, "option_counts": {
                    "00000000-0000-0000-0000-000000002102": 1,
                    "00000000-0000-0000-0000-000000002103": 0
                }}]
            }
        })),
        metadata: HistoryMetadata {
            author_id: Some(Uuid::from_u128(900)),
            created_at: HistoryTime::parse("2026-12-12T10:00:00Z").unwrap(),
            updated_at: None,
            native_source: Some(true),
        },
        starred: None,
        reactions: vec![],
        read: Some(true),
    };
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        vec![message],
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);
    assert!(ui.debug_bounds("poll-bubble").is_some());
}

impl Conversation {
    /// Передаёт сквозному тесту редактор разговора после проверки истории.
    pub(in crate::gpui_client) fn tested_composer(&self) -> Option<&Entity<Composer>> {
        self.sending.as_ref().map(|sending| &sending.view)
    }

    /// Проверяет, какой участок разговора получил фокус от клавиши Tab.
    pub(in crate::gpui_client) fn keyboard_focus(
        &self,
        window: &Window,
        app: &App,
    ) -> Option<&'static str> {
        if self.history_focus.is_focused(window) {
            Some("история")
        } else if self.sending.as_ref().is_some_and(|sending| {
            sending
                .view
                .read(app)
                .editor()
                .read(app)
                .focus_handle(app)
                .is_focused(window)
        }) {
            Some("редактор")
        } else {
            None
        }
    }

    /// Подставляет отказ записи и возвращает действие для восстановления рабочего источника.
    pub(in crate::gpui_client) fn fail_queue_write(
        &mut self,
    ) -> (Entity<Composer>, impl FnOnce(&mut Self) + use<>) {
        let sending = self.sending.as_mut().unwrap();
        let previous = std::mem::replace(
            &mut sending.source.save,
            Arc::new(|submission| {
                Box::pin(async move {
                    ConversationReply {
                        address: submission.address,
                        value: QueueWriteOutcome::WriteFailed,
                    }
                })
            }),
        );
        let restore = move |conversation: &mut Self| {
            conversation.sending.as_mut().unwrap().source.save = previous;
        };
        (sending.view.clone(), restore)
    }
}

/// Запрос разговора, который тест может завершить после следующих действий пользователя.
struct Request<T, U> {
    input: T,                  // Данные начала операции.
    reply: oneshot::Sender<U>, // Канал ответа, удерживаемый до нужного шага.
}

/// Три канала рабочего сценария: загрузка истории, проверка темы и запись очереди.
struct Requests {
    history: mpsc::Receiver<HistoryRequest>, // Открытие и обновление.
    resolve: mpsc::Receiver<
        Request<
            ConversationAddress,
            ConversationReply<
                Result<crate::gpui_client::composer::ResolvedDestination, DestinationError>,
            >,
        >,
    >, // Проверка темы.
    save: mpsc::Receiver<Request<Submission, ConversationReply<QueueWriteOutcome>>>, // Сохранение снимка.
}

/// Запрос страницы вместе с UUID исходящих строк, которые уже мог видеть пользователь.
type HistoryRequest =
    Request<(ConversationAddress, Load, Vec<Uuid>), ConversationReply<LoadResult>>;

/// Создаёт поток запросов с задержанным ответом.
fn send_request<T: Send + 'static, U: Send + 'static>(
    requests: &mpsc::Sender<Request<T, U>>,
    input: T,
) -> futures::future::BoxFuture<'static, U> {
    let (reply, output) = oneshot::channel();
    assert!(requests.send(Request { input, reply }).is_ok());
    Box::pin(async move { output.await.expect("Тест должен отправить ответ") })
}

/// Ожидает нужный вызов через штатный обработчик GPUI.
fn next<T, U>(requests: &mpsc::Receiver<Request<T, U>>, step: &str) -> Request<T, U> {
    requests
        .recv_timeout(Duration::from_millis(100))
        .unwrap_or_else(|_| panic!("Экран не запросил: {step}"))
}

/// Собирает разговор с полным адресом и источниками, чьи ответы выдаёт тест.
fn conversation(
    name: &'static str,
    revision: u64,
    cx: &mut Context<Conversation>,
) -> (Conversation, Requests) {
    conversation_with_panel(name, revision, None, cx)
}

/// Подключает к тестовому разговору тот же хост диалогов, что и у рабочего окна.
fn conversation_with_panel(
    name: &'static str,
    revision: u64,
    panel: Option<Entity<RightPanel>>,
    cx: &mut Context<Conversation>,
) -> (Conversation, Requests) {
    let address = ConversationAddress {
        route: ChatRoute {
            owner: OwnerContext {
                account_id: AccountId(name.into()),
                server: "https://workspace.test".into(),
                organization_id: "test-org".into(),
                project_id: "test-project".into(),
                user_id: Uuid::from_u128(900).to_string(),
            },
            scope: HistoryScope {
                stream_id: Uuid::from_u128(1000),
                topic_id: None,
            },
            entry: ChatEntry::Latest,
        },
        generation: SessionGeneration(1),
        revision: NavigationRevision(revision),
    };
    let (history, history_rx) = mpsc::channel();
    let (resolve, resolve_rx) = mpsc::channel();
    let (save, save_rx) = mpsc::channel();
    let source: Source = Arc::new(move |address, load, outgoing, _, cache| {
        drop(cache);
        send_request(&history, (address, load, outgoing))
    });
    let mut view = Conversation::with_source(address, source, None, None, cx);
    view.attach_composer(
        SendSource {
            resolve: Arc::new(move |address, _| send_request(&resolve, address)),
            save: Arc::new(move |submission| send_request(&save, submission)),
            poll: Arc::new(|address, _| {
                Box::pin(async move {
                    ConversationReply {
                        address,
                        value: Err(workspace_core::messenger::send::SendError::Unknown),
                    }
                })
            }),
        },
        panel,
        None,
        cx,
    );
    (
        view,
        Requests {
            history: history_rx,
            resolve: resolve_rx,
            save: save_rx,
        },
    )
}

/// Открывает тестовое окно на том же представлении разговора, что и приложение.
fn start(cx: &mut TestAppContext) -> (Entity<Conversation>, &mut VisualTestContext, Requests) {
    cx.update(|app| {
        Editor::bind_keys(app);
        crate::gpui_client::ui::TopBar::bind_keys(app);
    });
    let mut requests = None;
    let (view, ui) = cx.add_window_view(|_, cx| {
        let (view, channels) = conversation("test-a", 5, cx);
        requests = Some(channels);
        view
    });
    ui.simulate_resize(size(px(650.), px(530.)));
    ui.run_until_parked();
    (view, ui, requests.unwrap())
}

/// Публикует в экран подтверждённый хвост и записи очереди из одного снимка.
fn publish(
    requests: &Requests,
    expected: Load,
    messages: Vec<HistoryMessage>,
    outbox: Vec<OutboxEntry>,
    ui: &mut VisualTestContext,
) {
    publish_with_older(requests, expected, messages, outbox, HistoryEdge::End, ui);
}

/// Публикует окно истории, сохраняя возможность открыть страницу сверху.
fn publish_with_older(
    requests: &Requests,
    expected: Load,
    messages: Vec<HistoryMessage>,
    outbox: Vec<OutboxEntry>,
    older: HistoryEdge,
    ui: &mut VisualTestContext,
) {
    publish_with_edges(
        requests,
        expected,
        messages,
        (outbox, Vec::new()),
        (older, HistoryEdge::End),
        ui,
    );
}

/// Публикует снимок истории с заданными краями окна.
fn publish_with_edges(
    requests: &Requests,
    expected: Load,
    messages: Vec<HistoryMessage>,
    (outbox, sent): (Vec<OutboxEntry>, Vec<HistoryMessage>),
    (older, newer): (HistoryEdge, HistoryEdge),
    ui: &mut VisualTestContext,
) {
    let Request {
        input: (address, load, outgoing),
        reply,
    } = next(&requests.history, "снимок истории");
    assert_eq!(load, expected);
    assert!(sent.iter().all(|message| outgoing.contains(&message.id)));
    let scope = address.route.scope;
    assert!(
        reply
            .send(ConversationReply {
                address,
                value: Ok(Some(Snapshot {
                    sent,
                    first_unread: None,
                    unread_checked: false,
                    media_access: None,
                    window: HistoryWindow {
                        id: 7,
                        scope,
                        older,
                        newer,
                        needs_refresh: false,
                        messages
                    },
                    outbox: Some(outbox),
                }))
            })
            .is_ok()
    );
    ui.run_until_parked();
}

/// Возвращает проверенную тему или отказ для исходного разговора.
fn allow(requests: &Requests, value: Result<Uuid, DestinationError>, ui: &mut VisualTestContext) {
    let Request {
        input: address,
        reply,
    } = next(&requests.resolve, "проверка темы");
    let value = value.map(|topic| crate::gpui_client::composer::ResolvedDestination {
        encrypted: false,
        topic,
        closed: false,
        plain_target: None,
        restored_protected: false,
        draft: None,
    });
    assert!(reply.send(ConversationReply { address, value }).is_ok());
    ui.run_until_parked();
}

/// Нажимает видимую кнопку с реальным событием GPUI.
fn click(ui: &mut VisualTestContext, selector: &'static str) {
    let center = ui
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("На экране нет {selector}"))
        .center();
    ui.simulate_click(center, Modifiers::none());
    ui.run_until_parked();
}

/// Вставляет текст тем же сочетанием клавиш, что используется в окне.
fn paste(ui: &mut VisualTestContext, text: &str) {
    click(ui, "workspace-composer-editor");
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string(text.into())));
    ui.simulate_keystrokes("secondary-a secondary-v");
    ui.run_until_parked();
}

/// Прокручивает длинный перенесённый черновик и возвращает слежение за курсором при вводе.
#[gpui::test]
fn composer_editor_scrolls_long_text_and_reveals_caret_after_edit(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);

    let long_text = "Длинный текст с переносом строки ".repeat(160);
    paste(ui, &long_text);
    let editor = ui.read(|app| view.read(app).tested_composer().unwrap().read(app).editor());
    let initial = ui.read(|app| editor.read(app).scroll_offset_for_test());
    assert!(
        initial > px(0.),
        "длинный текст должен довести курсор до низа"
    );

    let position = ui
        .debug_bounds("workspace-composer-editor")
        .unwrap()
        .center();
    ui.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Pixels(point(px(0.), px(180.))),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
    });
    ui.run_until_parked();
    let scrolled = ui.read(|app| editor.read(app).scroll_offset_for_test());
    assert!(
        scrolled < initial,
        "колесо должно прокручивать к началу текста"
    );
    assert!(
        scrolled > px(0.),
        "прокрутка не должна перескочить к самому началу"
    );

    ui.simulate_event(ScrollWheelEvent {
        position,
        delta: ScrollDelta::Lines(point(0., 1.)),
        modifiers: Modifiers::none(),
        touch_phase: TouchPhase::Moved,
    });
    ui.run_until_parked();
    let line_scrolled = ui.read(|app| editor.read(app).scroll_offset_for_test());
    assert!(
        line_scrolled < scrolled,
        "колёсная прокрутка по строкам должна работать"
    );

    ui.simulate_keystrokes("left");
    ui.run_until_parked();
    let after_navigation = ui.read(|app| editor.read(app).scroll_offset_for_test());
    assert!(
        after_navigation > line_scrolled,
        "движение курсора должно снова показать его"
    );

    paste(ui, &long_text);
    let after_edit = ui.read(|app| editor.read(app).scroll_offset_for_test());
    assert!(
        after_edit >= initial,
        "ввод должен снова показать курсор у конца"
    );
    paste(ui, "Короткий текст");
    assert_eq!(
        ui.read(|app| editor.read(app).scroll_offset_for_test()),
        px(0.),
        "короткий черновик не должен сохранять прокрутку длинного текста"
    );
}

/// Проверяет показанный ввод, который ещё принадлежит этому разговору.
fn draft(view: &Entity<Conversation>, ui: &VisualTestContext) -> String {
    ui.read(|app| {
        view.read(app)
            .sending
            .as_ref()
            .unwrap()
            .view
            .read(app)
            .draft(app)
            .to_owned()
    })
}

/// Завершает задержанную запись с тем адресом, который был передан в исходный запрос.
fn saved(
    request: Request<Submission, ConversationReply<QueueWriteOutcome>>,
    value: Option<Uuid>,
    ui: &mut VisualTestContext,
) {
    assert!(
        request
            .reply
            .send(ConversationReply {
                address: request.input.address,
                value: value.map_or(QueueWriteOutcome::WriteFailed, QueueWriteOutcome::Saved),
            })
            .is_ok()
    );
    ui.run_until_parked();
}

/// При ошибке отправки компактное пояснение не скрывает доступное поле.
#[gpui::test]
fn blocked_composer_keeps_footer_compact(cx: &mut TestAppContext) {
    let (_, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Err(DestinationError::EncryptionUnavailable), ui);
    assert!(ui.debug_bounds("workspace-composer-editor").is_some());

    for (width, max_height) in [(650., 48.), (340., 72.), (220., 72.)] {
        ui.simulate_resize(size(px(width), px(530.)));
        ui.run_until_parked();
        let notice = ui.debug_bounds("conversation-send-notice").unwrap();
        let text = ui.debug_bounds("conversation-send-notice-text").unwrap();
        let button = ui.debug_bounds("conversation-send-retry").unwrap();
        assert!(notice.size.height <= px(max_height), "{notice:?}");
        assert!(text.size.width > px(140.), "{text:?}");
        assert!(notice.contains(&button.origin), "{notice:?}, {button:?}");
        assert!(button.bottom() <= notice.bottom() && button.right() <= notice.right());
    }

    click(ui, "conversation-send-retry");
    allow(&requests, Ok(TOPIC), ui);
    assert!(ui.debug_bounds("workspace-composer-editor").is_some());
}

/// Показывает переключатель диктовки в обычном поле редактора.
#[cfg(target_os = "macos")]
#[gpui::test]
fn composer_renders_local_dictation_control(cx: &mut TestAppContext) {
    let (_, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);

    let composer = ui.debug_bounds("conversation-composer").unwrap();
    let editor = ui.debug_bounds("conversation-composer-field").unwrap();
    let dictation = ui.debug_bounds("composer-dictation-toggle").unwrap();
    let text = ui.debug_bounds("workspace-composer-editor").unwrap();
    let send = ui.debug_bounds("conversation-send").unwrap();
    assert!(editor.size.width > px(200.));
    assert!(dictation.left() >= text.right(), "{text:?}, {dictation:?}");
    assert!(text.right() <= editor.right(), "{text:?}, {editor:?}");
    assert_eq!(dictation.size, size(px(40.), px(40.)));
    assert_eq!(dictation.left() - editor.right(), px(20.));
    assert_eq!(send.left() - dictation.right(), px(8.));
    assert_eq!(send.size, size(px(40.), px(40.)));
    assert_eq!(composer.right() - send.right(), px(20.));
}

/// Сохраняет место под диктовку и отправку в узком редакторе.
#[cfg(target_os = "macos")]
#[gpui::test]
fn narrow_composer_keeps_dictation_next_to_send_without_covering_editor(cx: &mut TestAppContext) {
    let (_, ui, requests) = start(cx);
    ui.simulate_resize(size(px(220.), px(530.)));
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);

    let composer = ui.debug_bounds("conversation-composer").unwrap();
    let editor = ui.debug_bounds("conversation-composer-field").unwrap();
    let text = ui.debug_bounds("workspace-composer-editor").unwrap();
    let dictation = ui.debug_bounds("composer-dictation-toggle").unwrap();
    let send = ui.debug_bounds("conversation-send").unwrap();
    assert_eq!(composer.size.width, px(220.));
    assert_eq!(dictation.size, size(px(40.), px(40.)));
    assert!(dictation.left() >= text.right(), "{text:?}, {dictation:?}");
    assert!(text.right() <= editor.right(), "{text:?}, {editor:?}");
    assert_eq!(dictation.left() - editor.right(), px(20.));
    assert_eq!(send.left() - dictation.right(), px(8.));
    assert_eq!(send.size, size(px(40.), px(40.)));
    assert_eq!(
        composer.right() - send.right(),
        px(20.),
        "{composer:?}, {send:?}"
    );
}

/// Кнопки остаются у нижнего края поля при росте текста в обоих режимах панели.
#[cfg(target_os = "macos")]
#[gpui::test]
fn composer_actions_stay_at_bottom_when_editor_grows(cx: &mut TestAppContext) {
    let (_, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);

    let initial = ui.debug_bounds("conversation-composer-field").unwrap();
    paste(ui, &"Длинный текст для нескольких строк. ".repeat(30));
    for expanded in [false, true] {
        if expanded {
            click(ui, "composer-toolbar-toggle");
        }
        let field = ui.debug_bounds("conversation-composer-field").unwrap();
        let dictation = ui.debug_bounds("composer-dictation-toggle").unwrap();
        let send = ui.debug_bounds("conversation-send").unwrap();
        assert!(field.size.height > initial.size.height);
        assert_eq!(dictation.size, size(px(40.), px(40.)));
        assert_eq!(send.size, dictation.size);
        assert_eq!(dictation.bottom(), field.bottom());
        assert_eq!(send.bottom(), field.bottom());
    }
}

/// Сохраняет цвет поля, текста и подсказки при любой теме рабочего окна.
#[gpui::test]
fn composer_input_colors_do_not_follow_window_theme(cx: &mut TestAppContext) {
    let _ = cx;
    for mode in [
        crate::gpui_client::ui::ThemeMode::Light,
        crate::gpui_client::ui::ThemeMode::Dark,
    ] {
        let palette = composer_field_palette(crate::gpui_client::ui::Palette::for_mode(mode));
        assert_eq!(palette.field, rgb(0x1b1b1d).into());
        assert_eq!(palette.text, rgb(0xffffff).into());
        assert_eq!(palette.text_muted, rgb(0x707070).into());
    }
}

/// Скрывает рамку поля одинаково в обычном и focused состоянии.
#[gpui::test]
fn composer_field_border_matches_inner_surface_when_focused(cx: &mut TestAppContext) {
    let _ = cx;
    for appearance in [
        crate::gpui_client::ui::FieldAppearance::Normal,
        crate::gpui_client::ui::FieldAppearance::Focused,
    ] {
        assert_eq!(composer_field_border_color(appearance), 0x1b1b1d);
    }
}

/// Нажатие кнопки запускает fake-запись без повторного чтения обновляемого Composer.
#[cfg(target_os = "macos")]
#[gpui::test]
fn clicking_local_dictation_uses_fake_capture_without_reentrant_composer_read(
    cx: &mut TestAppContext,
) {
    let profile = tempfile::tempdir().unwrap();
    cx.update(|app| install_ready_dictation_model(profile.path(), app));

    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    let composer = ui.update(|_, app| view.read(app).tested_composer().unwrap().clone());
    composer.update(ui, |composer, _| composer.use_fake_dictation_for_test());
    ui.run_until_parked();

    click(ui, "composer-dictation-toggle");
    let deadline = Instant::now() + Duration::from_secs(2);
    while !ui.read(|app| composer.read(app).is_dictation_recording_for_test())
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
        ui.run_until_parked();
    }
    assert!(ui.read(|app| composer.read(app).is_dictation_recording_for_test()));
    assert!(ui.debug_bounds("composer-dictation-waveform").is_some());
    click(ui, "composer-dictation-toggle");
}

/// Создаёт пустой файл нужного размера для выбранной модели. Тесты подменяют распознавание.
fn install_ready_dictation_model(profile: &std::path::Path, app: &mut App) {
    use crate::gpui_client::dictation;

    // Устанавливаем хранилище до создания файла, чтобы фоновой прогрев его не открывал.
    dictation::install(profile, app);
    let store = dictation::model_store(app);
    let model_path = store.model_path();
    assert!(model_path.starts_with(profile));
    std::fs::create_dir_all(model_path.parent().unwrap()).unwrap();
    std::fs::File::create_new(model_path)
        .unwrap()
        .set_len(store.download_size())
        .unwrap();
}

/// Второе нажатие во время подготовки отменяет запуск, не открывая микрофон.
#[cfg(target_os = "macos")]
#[gpui::test]
fn clicking_local_dictation_again_cancels_starting_state(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    let composer = ui.update(|_, app| view.read(app).tested_composer().unwrap().clone());
    composer.update(ui, |composer, cx| {
        composer.prepare_dictation_starting_for_test(cx)
    });
    ui.run_until_parked();

    assert!(ui.read(|app| composer.read(app).is_dictation_starting_for_test()));
    assert!(ui.debug_bounds("composer-dictation-waveform").is_none());
    click(ui, "composer-dictation-toggle");
    assert!(!ui.read(|app| composer.read(app).is_dictation_starting_for_test()));
    assert!(ui.debug_bounds("composer-dictation-waveform").is_none());
}

/// Отказ и пробелы не сохраняют сообщение. Ошибка SQLite оставляет текст; повтор даёт одну запись.
#[gpui::test]
fn accepts_only_valid_text_and_one_click_while_saving(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    assert!(ui.debug_bounds("conversation-send-notice").is_none());
    assert!(ui.debug_bounds("conversation-composer").is_some());
    allow(&requests, Err(DestinationError::EncryptionUnavailable), ui);
    assert!(ui.debug_bounds("conversation-send-notice").is_some());
    assert!(ui.debug_bounds("workspace-composer-editor").is_some());
    ui.simulate_keystrokes("enter");
    assert!(
        requests.save.try_recv().is_err(),
        "Запрещённая тема не допускает запись"
    );

    for width in [650., 340.] {
        ui.simulate_resize(size(px(width), px(530.)));
        ui.run_until_parked();
        let notice = ui.debug_bounds("conversation-send-notice").unwrap();
        let button = ui.debug_bounds("conversation-send-retry").unwrap();
        assert!(notice.contains(&button.origin), "{notice:?}, {button:?}");
        assert!(button.bottom() <= notice.bottom() && button.right() <= notice.right());
    }
    click(ui, "conversation-send-retry");
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, " \n ");
    click(ui, "conversation-send");
    assert!(
        requests.save.try_recv().is_err(),
        "Пробелы не считаются сообщением"
    );

    paste(ui, &"Ж".repeat(40_001));
    ui.simulate_keystrokes("enter");
    assert!(requests.save.try_recv().is_err());
    assert!(ui.debug_bounds("conversation-send-explanation").is_some());

    paste(ui, "Обычный текст");
    click(ui, "conversation-send");
    let first = next(&requests.save, "первая запись очереди");
    assert_eq!(first.input.topic, TOPIC);
    assert_eq!(first.input.markdown, "Обычный текст");
    click(ui, "conversation-send");
    assert!(
        requests.save.try_recv().is_err(),
        "Второй клик не создаёт запись"
    );
    saved(first, None, ui);
    assert_eq!(draft(&view, ui), "Обычный текст");
    assert!(ui.debug_bounds("conversation-send-explanation").is_some());

    click(ui, "conversation-send");
    saved(
        next(&requests.save, "успешный повтор записи"),
        Some(MESSAGE),
        ui,
    );
    assert!(
        draft(&view, ui).is_empty(),
        "Успешно записанная версия должна очиститься"
    );
    publish(&requests, Load::Read(7), vec![], vec![], ui);
}

/// Читает актуальное состояние меню. В debug_bounds GPUI остаётся геометрия закрытых элементов.
fn text_menu_open(view: &Entity<Conversation>, ui: &VisualTestContext) -> bool {
    ui.read(|app| {
        view.read(app)
            .tested_composer()
            .unwrap()
            .read(app)
            .editor()
            .read(app)
            .text_menu_is_open()
    })
}

/// Отпускает Enter после его нажатия, как при выборе команды меню в приложении.
fn confirm_text_menu(ui: &mut VisualTestContext) {
    ui.simulate_keystrokes("enter");
    ui.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    ui.run_until_parked();
}

/// Выбирает дату и время в календаре и заменяет выделенный текст общей меткой времени.
#[gpui::test]
fn composer_time_picker_inserts_a_canonical_time(cx: &mut TestAppContext) {
    use crate::platform::message_time::{current_local_datetime, local_datetime_to_utc};
    use workspace_core::messenger::references::{WorkspaceReferenceTarget, workspace_references};

    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    // GPUI может вернуть границы элемента из отрисованной ранее панели.
    let panel_open = |ui: &VisualTestContext| {
        ui.read(|app| {
            view.read(app)
                .tested_composer()
                .unwrap()
                .read(app)
                .tested_time_picker_is_open()
        })
    };
    let before = "Встреча X завтра";
    paste(ui, before);
    ui.simulate_keystrokes("left left left left left left left shift-left");
    click(ui, "composer-toolbar-toggle");
    let composer = ui.debug_bounds("conversation-composer").unwrap();
    click(ui, "composer-insert-time");
    assert!(ui.debug_bounds("composer-time-picker").is_some());
    assert!(ui.debug_bounds("date-time-picker").is_some());
    assert_eq!(ui.debug_bounds("conversation-composer").unwrap(), composer);
    assert_eq!(draft(&view, ui), before);

    ui.simulate_keystrokes("escape");
    ui.run_until_parked();
    assert!(!panel_open(ui));
    assert_eq!(draft(&view, ui), before);

    ui.simulate_keystrokes("enter");
    ui.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    ui.run_until_parked();
    assert!(ui.debug_bounds("composer-time-picker").is_some());
    ui.simulate_click(gpui::point(px(2.), px(2.)), Modifiers::none());
    ui.run_until_parked();
    assert!(!panel_open(ui));
    assert_eq!(draft(&view, ui), before);

    let initial_day = current_local_datetime().date();
    click(ui, "composer-insert-time");
    ui.simulate_keystrokes("right enter");
    click(ui, "time-picker-hour");
    ui.simulate_keystrokes("1 2");
    click(ui, "time-picker-minute");
    ui.simulate_keystrokes("3 4");
    click(ui, "time-picker-second");
    ui.simulate_keystrokes("7");
    assert_eq!(draft(&view, ui), before);
    click(ui, "composer-time-confirm");

    let expected = local_datetime_to_utc(
        initial_day
            .succ_opt()
            .unwrap()
            .and_hms_opt(12, 34, 7)
            .unwrap(),
    )
    .unwrap();
    let markdown = draft(&view, ui);
    assert!(markdown.starts_with("Встреча urn:time:"));
    assert!(markdown.ends_with(" завтра"));
    let references = workspace_references(&markdown);
    assert!(
        matches!(references.as_slice(), [reference] if reference.target == WorkspaceReferenceTarget::Time(expected))
    );
    ui.update(|window, app| {
        window.draw(app).clear();
        assert_eq!(view.read(app).keyboard_focus(window, app), Some("редактор"));
    });
    assert!(!panel_open(ui));

    click(ui, "conversation-send");
    let sent = next(&requests.save, "сообщение с выбранной датой");
    assert_eq!(sent.input.markdown, markdown);
    saved(sent, Some(MESSAGE), ui);
    publish(&requests, Load::Read(7), vec![], vec![], ui);
}

/// Удаляет одну карточку файла перед отправкой и передаёт в очередь только оставшуюся ссылку.
#[gpui::test]
fn composer_attachment_round_trip_queues_only_retained_file(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    let photo = Uuid::from_u128(65);
    let document = Uuid::from_u128(66);
    let retained = format!("[Отчёт](urn:file:{document}?name=report.pdf)");
    let draft_with_files =
        format!("Подпись\n\n![Кадр](urn:image:{photo}?name=frame.png)\n\n{retained}");
    paste(ui, &draft_with_files);
    assert_eq!(draft(&view, ui), draft_with_files);
    assert!(ui.debug_bounds("composer-attachment-remove-1").is_some());

    click(ui, "composer-attachment-remove-0");
    let expected = format!("Подпись\n\n{retained}");
    assert_eq!(draft(&view, ui), expected);
    click(ui, "conversation-send");
    let sent = next(&requests.save, "запись с оставшимся файлом");
    assert_eq!(sent.input.markdown, expected);
    saved(sent, Some(MESSAGE), ui);
    publish(&requests, Load::Read(7), vec![], vec![], ui);
}

/// Оставляет загруженные файлы вне незакрытого блока кода в фактическом снимке отправки.
#[gpui::test]
fn composer_attachment_queue_keeps_files_outside_unclosed_code(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    let code = "```rust\nlet value = 42;";
    paste(ui, code);
    let ids = [Uuid::from_u128(65), Uuid::from_u128(66)];
    let composer = ui.read(|app| view.read(app).tested_composer().unwrap().clone());
    ui.update(|_, app| {
        composer.update(app, |composer, cx| {
            for id in ids {
                composer.tested_complete_attachment(&format!("[Документ](urn:file:{id})"), cx);
            }
        });
    });
    ui.run_until_parked();
    click(ui, "conversation-send");
    let sent = next(&requests.save, "запись с файлами перед кодом");
    let references = workspace_core::messenger::references::media_references(&sent.input.markdown);
    assert_eq!(
        references
            .iter()
            .map(|reference| reference.file_id)
            .collect::<Vec<_>>(),
        ids
    );
    assert!(sent.input.markdown.ends_with(code));
    saved(sent, Some(MESSAGE), ui);
    publish(&requests, Load::Read(7), vec![], vec![], ui);
}

/// Системное меню работает в нормальном разговоре, удерживает Enter и сохраняет выделение.
#[gpui::test]
fn composer_text_menu_edits_selection_without_sending(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);

    click(ui, "workspace-composer-editor");
    ui.update(|_, app| app.write_to_clipboard(ClipboardItem::new_string("Ёж 🧪".into())));
    let editor_bounds = ui.debug_bounds("workspace-composer-editor").unwrap();
    ui.simulate_keystrokes("shift-f10");
    let menu_bounds = ui
        .debug_bounds("composer-text-menu")
        .expect("Меню видно в рабочем окне");
    assert_eq!(menu_bounds.size, size(px(180.), px(138.)));
    assert_eq!(
        ui.debug_bounds("workspace-composer-editor"),
        Some(editor_bounds)
    );
    click(ui, "composer-text-cut");
    click(ui, "composer-text-copy");
    click(ui, "composer-text-select-all");
    assert!(ui.debug_bounds("composer-text-menu").is_some());
    confirm_text_menu(ui);
    assert_eq!(draft(&view, ui), "Ёж 🧪");
    assert!(!text_menu_open(&view, ui));

    ui.simulate_keystrokes("menu end");
    assert!(ui.debug_bounds("composer-text-menu").is_some());
    confirm_text_menu(ui);
    // Правый клик даже вне выделенного слова не меняет исходный диапазон.
    let position = ui
        .debug_bounds("workspace-composer-editor")
        .unwrap()
        .center();
    ui.simulate_mouse_down(position, MouseButton::Right, Modifiers::none());
    ui.simulate_mouse_up(position, MouseButton::Right, Modifiers::none());
    ui.run_until_parked();
    assert!(ui.debug_bounds("composer-text-menu").is_some());
    click(ui, "composer-text-copy");
    assert_eq!(draft(&view, ui), "Ёж 🧪");
    assert!(!text_menu_open(&view, ui));
    let copied = ui.update(|_, app| app.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(copied.as_deref(), Some("Ёж 🧪"));

    ui.simulate_keystrokes("right shift-left shift-f10 escape");
    assert!(!text_menu_open(&view, ui));
    ui.simulate_keystrokes("shift-f10");
    confirm_text_menu(ui);
    assert_eq!(draft(&view, ui), "Ёж ");
    let selected = ui.update(|_, app| app.read_from_clipboard().and_then(|item| item.text()));
    assert_eq!(selected.as_deref(), Some("🧪"));
    assert!(
        requests.save.try_recv().is_err(),
        "Меню не отправляет черновик по Enter"
    );
}

/// Меню закрывается снаружи, а сохранение снимка временно отключает его команды.
#[gpui::test]
fn composer_text_menu_dismisses_outside_and_disables_during_save(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, "Черновик");

    ui.simulate_keystrokes("enter secondary-a shift-f10");
    let attempt = next(&requests.save, "сохранение черновика под открытым меню");
    assert!(ui.debug_bounds("composer-text-menu").is_some());
    click(ui, "composer-text-cut");
    confirm_text_menu(ui);
    assert!(draft(&view, ui).is_empty());
    assert!(text_menu_open(&view, ui));

    let exposed = ui.debug_bounds("conversation-send").unwrap().center();
    ui.simulate_click(exposed, Modifiers::none());
    ui.run_until_parked();
    assert!(!text_menu_open(&view, ui));
    saved(attempt, None, ui);
    assert_eq!(draft(&view, ui), "Черновик");
    assert!(requests.save.try_recv().is_err());

    click(ui, "workspace-composer-editor");
    ui.simulate_keystrokes("shift-f10");
    assert!(text_menu_open(&view, ui));
    click(ui, "conversation-send");
    assert!(!text_menu_open(&view, ui));
    let retry = next(&requests.save, "кнопка под немодальным меню");
    assert_eq!(retry.input.markdown, "Черновик");
    saved(retry, None, ui);
}

/// Старый отказ записи не меняет более новую успешную проверку той же темы.
#[gpui::test]
fn stale_write_rejection_keeps_the_latest_destination_confirmation(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, "Черновик при сбросе");
    click(ui, "conversation-send");
    let late = next(&requests.save, "задержанная проверка перед записью");

    let address = late.input.address.clone();
    ui.update(|_, app| {
        view.update(app, |view, cx| {
            view.apply_sync(
                &address,
                SyncUpdate {
                    context: address.route.owner.clone(),
                    generation: address.generation,
                    change: SyncChange::MessengerReset,
                },
                cx,
            );
        })
    });
    ui.run_until_parked();
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);

    assert!(
        late.reply
            .send(ConversationReply {
                address,
                value: QueueWriteOutcome::DestinationUnavailable(
                    DestinationError::EncryptionUnavailable,
                ),
            })
            .is_ok()
    );
    ui.run_until_parked();
    assert_eq!(draft(&view, ui), "Черновик при сбросе");
    assert!(ui.debug_bounds("conversation-send-retry").is_none());
    click(ui, "conversation-send");
    let fresh = next(&requests.save, "запись после новой проверки");
    assert_eq!(fresh.input.topic, TOPIC);
    assert_eq!(fresh.input.markdown, "Черновик при сбросе");
    saved(fresh, Some(MESSAGE), ui);
    assert!(draft(&view, ui).is_empty());
    publish(&requests, Load::Read(7), vec![], vec![], ui);
}

/// Выбор стикера сразу передаёт ссылку в очередь и оставляет черновик после ответа.
#[gpui::test]
fn sticker_submission_preserves_the_composer_draft(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, "Незаконченный текст");
    let sticker = Uuid::from_u128(123);
    let composer = ui.read(|app| view.read(app).tested_composer().unwrap().clone());
    ui.update(|_, app| {
        composer.update(app, |composer, cx| {
            composer.submit_sticker(sticker, cx);
            composer.submit_sticker(sticker, cx);
        });
    });
    ui.run_until_parked();
    let submission = next(&requests.save, "Отправка выбранного стикера");
    assert_eq!(submission.input.topic, TOPIC);
    assert_eq!(
        submission.input.markdown,
        format!("![sticker](urn:sticker:{sticker})"),
    );
    assert!(submission.input.quote_sources.is_empty());
    assert!(requests.save.try_recv().is_err());
    saved(submission, Some(MESSAGE), ui);
    assert_eq!(draft(&view, ui), "Незаконченный текст");
    publish(&requests, Load::Read(7), vec![], vec![], ui);
}

/// Передаёт Unicode в очередь и сразу освобождает поле для следующего сообщения.
#[gpui::test]
fn composer_sends_known_shortcodes_and_clears_the_draft(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    let original = "Привет :smile: `:smile:` :smi :unknown:";
    paste(ui, original);
    ui.simulate_keystrokes("enter");
    ui.run_until_parked();
    let submission = next(&requests.save, "Отправка текста с шорткодами");
    assert_eq!(
        submission.input.markdown,
        "Привет 😄 `:smile:` :smi :unknown:"
    );
    assert!(draft(&view, ui).is_empty());
    saved(submission, Some(MESSAGE), ui);
    assert!(draft(&view, ui).is_empty());
    publish(&requests, Load::Read(7), vec![], vec![], ui);
}

/// Рабочий редактор передаёт Enter один раз, а AppKit подтверждает композицию отдельно.
#[gpui::test]
fn editor_keyboard_and_ime_share_the_same_send_path(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, "Строка 🧪");
    ui.simulate_keystrokes("right shift-enter");
    assert_eq!(draft(&view, ui), "Строка 🧪\n");
    assert!(requests.save.try_recv().is_err());

    let editor = ui.read(|app| {
        view.read(app)
            .sending
            .as_ref()
            .unwrap()
            .view
            .read(app)
            .editor()
    });
    ui.update(|window, app| {
        editor.update(app, |field, cx| {
            field.replace_and_mark_text_in_range(None, "仮", Some(0..1), window, cx);
        });
    });
    ui.run_until_parked();
    ui.simulate_keystrokes("shift-f10 enter");
    assert!(!text_menu_open(&view, ui));
    assert!(requests.save.try_recv().is_err());
    assert_eq!(draft(&view, ui), "Строка 🧪\n仮");

    ui.update(|window, app| {
        editor.update(app, |field, cx| {
            field.replace_text_in_range(None, "確定", window, cx);
        });
    });
    ui.run_until_parked();
    ui.simulate_keystrokes("enter");
    let submission = next(&requests.save, "Enter после подтверждения IME");
    assert_eq!(submission.input.markdown, "Строка 🧪\n確定");
    saved(submission, None, ui);
    assert_eq!(draft(&view, ui), "Строка 🧪\n確定");

    ui.simulate_event(KeyDownEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
        is_held: true,
    });
    ui.run_until_parked();
    assert!(
        requests.save.try_recv().is_err(),
        "Удержание Enter не повторяет сбой"
    );
    assert!(ui.update(|window, app| editor.focus_handle(app).is_focused(window)));

    click(ui, "conversation-send");
    saved(next(&requests.save, "Повтор кнопкой"), Some(MESSAGE), ui);
    assert!(draft(&view, ui).is_empty());
    assert!(ui.update(|window, app| editor.focus_handle(app).is_focused(window)));
    publish(&requests, Load::Read(7), vec![], vec![], ui);
}

/// Перенос и рост редактора оставляют опору читателя на месте и сохраняют нижнюю привязку.
#[gpui::test]
fn editor_growth_preserves_reading_anchor_and_tail(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    let stream_id = ui.read(|app| view.read(app).address().route.scope.stream_id);
    let messages = (1..=60)
        .map(|index| HistoryMessage {
            starred: None,
            read: None,
            id: Uuid::from_u128(index),
            stream_id,
            topic_id: TOPIC,
            body: MessageBody::Markdown("Синтетическая строка".into()),
            reactions: Vec::new(),
            metadata: HistoryMetadata {
                native_source: None,
                author_id: Some(Uuid::from_u128(900)),
                created_at: HistoryTime::parse("2026-11-17T07:10:30Z").unwrap(),
                updated_at: None,
            },
        })
        .collect();
    publish(
        &requests,
        Load::Open(ChatEntry::Latest),
        messages,
        vec![],
        ui,
    );
    allow(&requests, Ok(TOPIC), ui);

    let empty = ui.debug_bounds("workspace-composer-editor").unwrap();
    let field = ui.debug_bounds("conversation-composer-field").unwrap();
    assert_eq!(empty.size.height, px(38.));
    let send = ui.debug_bounds("conversation-send").unwrap();
    assert_eq!(send.size, size(px(40.), px(36.)));
    assert_eq!(send.top(), field.top() + px(2.));
    assert_eq!(send.bottom(), field.bottom() - px(2.));

    // Измеряем верх последней строки от нижнего края списка. Её высота и текст не меняются.
    let tail_inset = |ui: &VisualTestContext| {
        ui.read(|app| {
            let viewport = &view.read(app).viewport;
            viewport.list().viewport_bounds().size.height
                - px(viewport.y(Uuid::from_u128(60)).unwrap())
        })
    };
    let inset_before = tail_inset(ui);
    paste(
        ui,
        "Длинная строка, которая переносится в узком окне. "
            .repeat(3)
            .as_str(),
    );
    let wide = ui
        .debug_bounds("workspace-composer-editor")
        .unwrap()
        .size
        .height;
    assert!(wide > empty.size.height);
    assert_eq!(tail_inset(ui), inset_before);

    ui.simulate_resize(size(px(340.), px(530.)));
    ui.run_until_parked();
    let narrow = ui
        .debug_bounds("workspace-composer-editor")
        .unwrap()
        .size
        .height;
    assert!(
        narrow > wide,
        "Перенос должен увеличить высоту поля: {wide:?} → {narrow:?}"
    );
    paste(ui, "");
    let narrow_empty_height = ui
        .debug_bounds("workspace-composer-editor")
        .unwrap()
        .size
        .height;
    assert_eq!(tail_inset(ui), inset_before);

    ui.update(|_, app| {
        view.update(app, |view, cx| {
            view.viewport.list().scroll_to(ListOffset {
                item_ix: 8,
                offset_in_item: px(11.),
            });
            cx.notify();
        })
    });
    ui.run_until_parked();
    let anchor = Uuid::from_u128(9);
    let anchor_y =
        |ui: &VisualTestContext| ui.read(|app| view.read(app).viewport.y(anchor).unwrap());
    let before = anchor_y(ui);
    let long_text = "Длинный черновик 🧪\r\n".repeat(50);
    paste(ui, &long_text);
    assert_eq!(draft(&view, ui), long_text.replace("\r\n", "\n"));
    assert_eq!(
        ui.debug_bounds("workspace-composer-editor")
            .unwrap()
            .size
            .height,
        px(126.)
    );
    assert_eq!(anchor_y(ui), before);
    paste(ui, "");
    assert_eq!(
        ui.debug_bounds("workspace-composer-editor")
            .unwrap()
            .size
            .height,
        narrow_empty_height
    );
    assert_eq!(anchor_y(ui), before);
}

/// Поле очищается до записи очереди, а поздний ответ сохраняет новый ввод и черновик другого аккаунта.
#[gpui::test]
fn send_clears_immediately_and_late_results_keep_the_next_draft(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, "Первый черновик");
    click(ui, "conversation-send");
    let first = next(&requests.save, "старый черновик");
    assert_eq!(first.input.markdown, "Первый черновик");
    assert!(
        draft(&view, ui).is_empty(),
        "Запись очереди ещё не завершена"
    );
    ui.simulate_keystrokes("n e x t");
    assert_eq!(draft(&view, ui), "next");
    saved(first, Some(MESSAGE), ui);
    assert_eq!(draft(&view, ui), "next");
    publish(&requests, Load::Read(7), vec![], vec![], ui);

    click(ui, "conversation-send");
    let late = next(&requests.save, "отправка из A");
    assert_eq!(late.input.markdown, "next");
    assert_eq!(late.input.address.route.owner.account_id.0, "test-a");
    ui.simulate_keystrokes("n e w");
    let first_composer = ui.read(|app| view.read(app).tested_composer().unwrap().downgrade());
    let mut second_requests = None;
    let second = ui.update(|window, app| {
        window.replace_root(app, |_, cx| {
            let (view, channels) = conversation("test-b", 6, cx);
            second_requests = Some(channels);
            view
        })
    });
    drop(view);
    ui.run_until_parked();
    let second_requests = second_requests.unwrap();
    publish(
        &second_requests,
        Load::Open(ChatEntry::Latest),
        vec![],
        vec![],
        ui,
    );
    allow(&second_requests, Ok(TOPIC), ui);
    paste(ui, "Черновик B");
    let old_composer = ui.read(|_| {
        first_composer
            .upgrade()
            .expect("отправка держит композер A")
    });
    saved(late, None, ui);
    assert_eq!(draft(&second, ui), "Черновик B");
    assert_eq!(
        ui.read(|app| old_composer.read(app).draft(app).to_owned()),
        "next\n\nnew"
    );
    assert!(
        second_requests.save.try_recv().is_err(),
        "Ответ A не записывает ничего в B"
    );
}

/// Отказ записи ждёт подтверждения IME и возвращает прежний текст перед новым вводом.
#[gpui::test]
fn failed_send_restores_the_original_without_interrupting_the_next_ime(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, "Первое");
    ui.simulate_keystrokes("enter");
    let pending = next(&requests.save, "отправка через Enter");
    assert!(draft(&view, ui).is_empty());

    let editor = ui.read(|app| view.read(app).tested_composer().unwrap().read(app).editor());
    ui.update(|window, app| {
        editor.update(app, |field, cx| {
            field.replace_and_mark_text_in_range(None, "仮", Some(0..1), window, cx);
        });
    });
    saved(pending, None, ui);
    assert_eq!(draft(&view, ui), "仮");

    ui.update(|window, app| {
        editor.update(app, |field, cx| {
            field.replace_text_in_range(None, "確定", window, cx);
        });
    });
    ui.run_until_parked();
    assert_eq!(draft(&view, ui), "Первое\n\n確定");
    assert!(ui.debug_bounds("conversation-send-explanation").is_some());
}

/// Передаёт событие от core маршруту, который сейчас открыт в окне.
fn changed(view: &Entity<Conversation>, ui: &mut VisualTestContext, change: SyncChange) {
    ui.update(|_, app| {
        view.update(app, |view, cx| {
            let address = view.address().clone();
            let update = SyncUpdate {
                context: address.route.owner.clone(),
                generation: address.generation,
                change,
            };
            view.apply_sync(&address, update, cx);
        })
    });
    ui.run_until_parked();
}

/// Запись с неизвестным исходом остаётся видимой. Подтверждения и повторы дают одну строку UUID.
#[gpui::test]
fn keeps_unknown_delivery_and_deduplicates_after_confirmation(cx: &mut TestAppContext) {
    let (view, ui, requests) = start(cx);
    publish(&requests, Load::Open(ChatEntry::Latest), vec![], vec![], ui);
    allow(&requests, Ok(TOPIC), ui);
    paste(ui, "Проверка отправки");
    click(ui, "conversation-send");
    let request = next(&requests.save, "запись текста");
    let scope = request.input.address.route.scope;
    let prepared = PreparedSend {
        canonical_id: Uuid::from_u128(2000),
        public_id: MESSAGE,
        stream_id: scope.stream_id,
        topic_id: TOPIC,
        body: workspace_core::storage::PreparedSendBody::Markdown(request.input.markdown.clone()),
    };
    saved(request, Some(MESSAGE), ui);
    let waiting = OutboxEntry {
        snapshot: prepared.clone(),
        status: DeliveryStatus::Waiting,
    };
    publish(&requests, Load::Read(7), vec![], vec![waiting], ui);
    ui.read(|app| assert!(view.read(app).viewport.y(MESSAGE).is_some()));

    changed(&view, ui, SyncChange::OutboxChanged { scope });
    let unknown = OutboxEntry {
        snapshot: prepared,
        status: DeliveryStatus::Unknown,
    };
    publish(&requests, Load::Read(7), vec![], vec![unknown.clone()], ui);
    ui.read(|app| {
        let conversation = view.read(app);
        assert_eq!(conversation.outbox[0].status, DeliveryStatus::Unknown);
        assert_eq!(conversation.viewport.list().item_count(), 1);
        assert!(conversation.viewport.y(MESSAGE).is_some());
    });

    assert!(ui.debug_bounds("history-delivery-unknown").is_some());

    let confirmed = HistoryMessage {
        starred: None,
        read: None,
        id: MESSAGE,
        stream_id: scope.stream_id,
        topic_id: TOPIC,
        body: MessageBody::Markdown("Проверка отправки".into()),
        reactions: Vec::new(),
        metadata: HistoryMetadata {
            native_source: None,
            author_id: Some(Uuid::from_u128(900)),
            created_at: HistoryTime::parse("2026-11-17T07:10:30Z").unwrap(),
            updated_at: None,
        },
    };
    changed(
        &view,
        ui,
        SyncChange::HistoryMessageCreated {
            scope,
            message_id: MESSAGE,
        },
    );
    publish(
        &requests,
        Load::Read(7),
        vec![confirmed.clone()],
        vec![unknown],
        ui,
    );
    ui.read(|app| assert_eq!(view.read(app).viewport.list().item_count(), 1));
    changed(&view, ui, SyncChange::OutboxChanged { scope });
    publish(&requests, Load::Read(7), vec![confirmed], vec![], ui);
    ui.read(|app| {
        let conversation = view.read(app);
        assert!(conversation.outbox.is_empty());
        assert_eq!(conversation.viewport.list().item_count(), 1);
        assert!(conversation.viewport.y(MESSAGE).is_some());
    });
}

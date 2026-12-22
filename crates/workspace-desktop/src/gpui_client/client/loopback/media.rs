//! Проверяет фото и видео в истории через настоящий Core и авторизованный локальный сервер.

use gpui::{KeyUpEvent, Keystroke};

use super::*;

const FILE: Uuid = Uuid::from_u128(90);
const QUOTE_OTHER_FILE: Uuid = Uuid::from_u128(519);
const QUOTE_ROW: Uuid = Uuid::from_u128(520);
const QUOTE_SELECTED_ROW: Uuid = Uuid::from_u128(521);
const QUOTE_DENIED_SOURCE: Uuid = Uuid::from_u128(522);
const QUOTE_DENIED_ROW: Uuid = Uuid::from_u128(523);
const QUOTE_DENIED_FILE: Uuid = Uuid::from_u128(524);
const CARD: &str = "history-attachment-00000000-0000-0000-0000-000000000048-0";
const DOCUMENT_CARD: &str = "history-attachment-00000000-0000-0000-0000-000000000048-1";
const ROW: &str = "history-message-00000000-0000-0000-0000-000000000048";
const CAPTION: &str = "history-reply-body-00000000-0000-0000-0000-000000000048";
const VIDEO: &[u8] = include_bytes!("../../../../../../tests/fixtures/media/synthetic-video.mov");

/// Возвращает тестовое вложение и считает запросы всего HTTPS-сервера.
pub(super) struct Fixture {
    pub(super) requests: AtomicUsize, // Включает запросы членства и истории.
    pub(super) downloads: AtomicUsize, // Запросы оригиналов вложений.
    refused_downloads: AtomicUsize,   // Файловые запросы, на которые сервер вернул 403.
    file_deleted: AtomicBool,         // Основное фото больше нельзя получить по HTTPS.
    pub(super) live: broadcast::Sender<RecoverySignal>, // События файлов на локальном WSS.
    gallery: bool,                    // Включает референсы обеих тем канала и четыре типа записей.
    video: bool,                      // Подменяет снимок коротким синтетическим роликом.
    album: bool,                      // Добавляет четыре кадра с портретом первым.
    document: bool,                   // Добавляет отдельный документ после фото.
    quotes: bool, // Показывает обычные цитаты, выделенный фрагмент и отказ чтения файла.
    omit_dimensions: bool, // В ссылке старого сообщения нет ширины и высоты.
    image_width: u32, // Ширина фото в метаданных ссылки.
    image_height: u32, // Высота фото в метаданных ссылки.
}

impl Fixture {
    /// Настраивает счётчики и канал событий вложения.
    fn new() -> Self {
        Self {
            requests: AtomicUsize::new(0),
            downloads: AtomicUsize::new(0),
            refused_downloads: AtomicUsize::new(0),
            file_deleted: AtomicBool::new(false),
            live: broadcast::channel(16).0,
            gallery: false,
            video: false,
            album: false,
            document: false,
            quotes: false,
            omit_dimensions: false,
            image_width: 600,
            image_height: 1200,
        }
    }

    /// Использует тот же сервер вложений для каталога канала.
    pub(super) fn for_gallery() -> Self {
        Self {
            gallery: true,
            ..Self::new()
        }
    }

    /// Считает каждый входящий запрос, в том числе начальную смену протокола WSS.
    pub(super) fn observe(&self) {
        self.requests.fetch_add(1, Ordering::SeqCst);
    }

    /// Отдаёт обычную историю со ссылкой и разрешённый PNG.
    pub(super) fn response(
        &self,
        request: &Request<Incoming>,
        user: &str,
        peer: &str,
    ) -> Option<Response<Full<Bytes>>> {
        if self.gallery
            && let Some((response, is_download)) = super::gallery::response(request, user, peer)
        {
            if is_download {
                self.downloads.fetch_add(1, Ordering::SeqCst);
            }
            return Some(response);
        }
        let path = request.uri().path();
        let (mime, name, bytes) = if self.video {
            ("video/quicktime", "clip.mov", VIDEO)
        } else {
            ("image/png", "photo.png", AVATAR_PNG)
        };
        let is_first_image =
            path == format!("/api/workspace/v1/messenger/files/{FILE}/actions/download");
        if is_first_image
            || (self.quotes
                && path
                    == format!(
                        "/api/workspace/v1/messenger/files/{QUOTE_OTHER_FILE}/actions/download"
                    ))
        {
            assert_eq!((request.method(), user), (&Method::GET, USER));
            if is_first_image && self.file_deleted.load(Ordering::SeqCst) {
                return Some(json_response(StatusCode::NOT_FOUND, Value::Null));
            }
            self.downloads.fetch_add(1, Ordering::SeqCst);
            return Some(
                Response::builder()
                    .status(StatusCode::OK)
                    .header(header::CONTENT_TYPE, mime)
                    .body(Full::new(Bytes::from_static(bytes)))
                    .unwrap(),
            );
        }
        if self.quotes
            && path
                == format!("/api/workspace/v1/messenger/files/{QUOTE_DENIED_FILE}/actions/download")
        {
            assert_eq!((request.method(), user), (&Method::GET, USER));
            self.refused_downloads.fetch_add(1, Ordering::SeqCst);
            return Some(json_response(StatusCode::FORBIDDEN, Value::Null));
        }
        (path == MESSAGES
            && request.method() == Method::GET
            && query_value(request, "stream_uuid") == Some(STREAM))
        .then(|| {
            let mut messages = vec![(FRESH_ROW, self.message(name, mime, bytes.len()))];
            if self.quotes {
                append_quote_messages(&mut messages);
            }
            let mut rows: Vec<_> = messages
                .into_iter()
                .enumerate()
                .map(|(index, (id, content))| {
                    json!({
                        "uuid": id, "stream_uuid": STREAM, "topic_uuid": TOPIC,
                        "project_id": PROJECT, "user_uuid": user, "author_uuid": peer,
                        "created_at": format!("2026-11-17T10:00:{index:02}Z"),
                        "payload": {"kind": "markdown", "content": content},
                    })
                })
                .collect();
            if query_value(request, "sort_dir") != Some("asc") {
                rows.reverse();
            }
            json_response(StatusCode::OK, json!(rows))
        })
    }

    /// Готовит одиночное фото с подписью, видео без подписи или подборку из четырёх плиток.
    fn message(&self, name: &str, mime: &str, bytes: usize) -> String {
        let link = |width, height| {
            let dimensions = if self.omit_dimensions {
                String::new()
            } else {
                format!("&w={width}&h={height}")
            };
            format!(
                "[{name}](urn:file:{FILE}?name={name}&content_type={mime}{dimensions}&size={bytes})"
            )
        };
        if self.album {
            [
                link(600, 1000),
                link(600, 300),
                link(800, 600),
                link(600, 300),
                "Подпись к альбому".into(),
            ]
            .join("\n\n")
        } else if self.video {
            link(600, 300)
        } else {
            let mut message = format!(
                "Подпись к медиа\n\n{}",
                link(self.image_width, self.image_height)
            );
            if self.document {
                let id = Uuid::from_u128(91);
                message.push_str(&format!(
                    "\n\n[project-plan.pdf](urn:file:{id}?name=project-plan.pdf&content_type=application/pdf&size=100)"
                ));
            }
            message
        }
    }
}

/// Добавляет документ перед фото, второе фото и ответы на доступные и недоступные части.
fn append_quote_messages(messages: &mut Vec<(Uuid, String)>) {
    use workspace_core::messenger::quote::reference;

    let image = |id| {
        format!(
            "[other.png](urn:file:{id}?name=other.png&content_type=image/png&w=1000&h=150&size={})",
            AVATAR_PNG.len()
        )
    };
    let first = &mut messages[0].1;
    let document = Uuid::from_u128(526);
    first.insert_str(
        0,
        &format!(
            "[document.pdf](urn:file:{document}?name=document.pdf&content_type=application/pdf)\n\n"
        ),
    );
    first.push_str("\n\n");
    first.push_str(&image(QUOTE_OTHER_FILE));
    messages.extend([
        (QUOTE_ROW, reference(FRESH_ROW, "Автор", None)),
        (
            QUOTE_SELECTED_ROW,
            reference(FRESH_ROW, "Автор", Some("Подпись")),
        ),
        (
            QUOTE_DENIED_SOURCE,
            format!("Подпись к фото\n\n{}", image(QUOTE_DENIED_FILE)),
        ),
        (
            QUOTE_DENIED_ROW,
            reference(QUOTE_DENIED_SOURCE, "Автор", None),
        ),
    ]);
}

/// Показывает первый авторизованный квадрат слева от текста и сохраняет цитату при отказе.
#[gpui::test]
fn reply_quotes_show_only_first_image_in_history_and_composer(cx: &mut TestAppContext) {
    const HISTORY_QUOTE: &str = "history-quote-00000000-0000-0000-0000-000000000208-0";
    const SELECTED_QUOTE: &str = "history-quote-00000000-0000-0000-0000-000000000209-0";
    const DENIED_QUOTE: &str = "history-quote-00000000-0000-0000-0000-00000000020b-0";
    const IMAGE: &str = "reply-quote-image-00000000-0000-0000-0000-000000000048-00000000-0000-0000-0000-00000000005a";
    const OTHER_IMAGE: &str = "reply-quote-image-00000000-0000-0000-0000-000000000048-00000000-0000-0000-0000-000000000207";
    const SOURCE_BUBBLE: &str = "history-quick-bubble-00000000-0000-0000-0000-000000000048";
    const REPLY: &str = "history-reply-00000000-0000-0000-0000-000000000048";

    cx.update(bind_keys);
    let server = Server::serve(Received {
        media: Some(Fixture {
            quotes: true,
            image_width: 1000,
            image_height: 150,
            ..Fixture::new()
        }),
        ..Received::default()
    });
    let media = server.state.media.as_ref().unwrap();
    let downloads = &media.downloads;
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(1200.)));
    until(
        ui,
        "каталог сохранённого входа",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, CHAT_ROW);
    until(
        ui,
        "история отрисовала источник с двумя фото",
        |ui| ui.debug_bounds(SOURCE_BUBBLE).is_some(),
    );
    until(
        ui,
        "история отрисовала карточку целой цитаты",
        |ui| ui.debug_bounds(HISTORY_QUOTE).is_some(),
    );
    until(
        ui,
        "история отрисовала первое фото внутри целой цитаты",
        |ui| ui.debug_bounds(IMAGE).is_some(),
    );
    until(
        ui,
        "в исходном сообщении загрузились оба файла",
        |_| downloads.load(Ordering::SeqCst) >= 2,
    );
    until(
        ui,
        "сервер отказал в чтении первого фото другой цитаты",
        |_| media.refused_downloads.load(Ordering::SeqCst) > 0,
    );
    assert_eq!(downloads.load(Ordering::SeqCst), 2);
    let quote = ui.debug_bounds(HISTORY_QUOTE).unwrap();
    let image = ui.debug_bounds(IMAGE).unwrap();
    assert_eq!(image.size, size(px(48.), px(48.)));
    assert!(quote.contains(&image.center()));
    assert!(image.left() - quote.left() < px(16.));
    assert!(ui.debug_bounds(SELECTED_QUOTE).unwrap().size.height < quote.size.height);
    // У исчезнувших элементов GPUI может оставить прежние координаты в тестовой карте.
    // Изменение высоты живой карточки показывает, что кадр освободил место и текст сохранился.
    until(
        ui,
        "карточка после 403 оставила место только для автора и текста",
        |ui| {
            ui.debug_bounds(DENIED_QUOTE).is_some_and(|denied| {
                denied.size.height >= px(42.) && denied.size.height < quote.size.height
            })
        },
    );
    assert!(ui.debug_bounds(OTHER_IMAGE).is_none());

    let source = ui.debug_bounds(SOURCE_BUBBLE).unwrap();
    ui.simulate_mouse_move(source.center(), None, Modifiers::none());
    until(
        ui,
        "доступна кнопка ответа на фото",
        |ui| ui.debug_bounds(REPLY).is_some(),
    );
    click(ui, REPLY);
    until(
        ui,
        "предпросмотр редактора показывает квадрат из кэша",
        |ui| {
            let Some(preview) = ui.debug_bounds("composer-reply-preview") else {
                return false;
            };
            ui.debug_bounds(IMAGE).is_some_and(|image| {
                image.size == size(px(48.), px(48.)) && preview.contains(&image.center())
            })
        },
    );
    assert_eq!(downloads.load(Ordering::SeqCst), 2);
    let preview = ui.debug_bounds("composer-reply-preview").unwrap();

    media.file_deleted.store(true, Ordering::SeqCst);
    assert!(
        media
            .live
            .send(RecoverySignal::Event(json!({
                "schema_version": 1, "uuid": Uuid::from_u128(525),
                "epoch_generation": "local", "epoch_version": 2,
                "project_id": PROJECT, "user_uuid": USER,
                "object_type": "file", "action": "deleted",
                "payload": {"kind": "file.deleted", "uuid": FILE},
            })))
            .is_ok()
    );
    until(
        ui,
        "удалённый кадр исчез из обеих открытых цитат",
        |ui| {
            ui.debug_bounds("composer-reply-preview")
                .is_some_and(|bounds| bounds.size.height < preview.size.height)
                && ui.debug_bounds(HISTORY_QUOTE).is_some_and(|bounds| {
                    bounds.size.height >= px(42.) && bounds.size.height < quote.size.height
                })
        },
    );
    assert_eq!(downloads.load(Ordering::SeqCst), 2);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Находит конкретный сохранённый оригинал, проверяя его байты.
fn original(profile: &std::path::Path) -> std::path::PathBuf {
    let paths = std::fs::read_dir(profile.join("messenger-media")).unwrap();
    paths
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.extension().is_some_and(|extension| extension == "bin")
                && std::fs::read(path).is_ok_and(|bytes| bytes == AVATAR_PNG)
        })
        .expect("оригинал сохранён кэшем")
}

/// Фото появляется до клика, Escape возвращает фокус, после удаления копии снова нужен GET.
#[gpui::test]
fn photo_attachment_reopens_through_core_cache(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::serve(Received {
        media: Some(Fixture::new()),
        ..Received::default()
    });
    let counts = server.state.media.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "каталог сохранённого входа",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, CHAT_ROW);
    until(
        ui,
        "история и проверка редактора завершились",
        |ui| {
            ui.debug_bounds(CARD).is_some()
                && server.state.ready.load(Ordering::SeqCst) > 0
                && ui.read(|app| {
                    client
                        .read(app)
                        .conversation
                        .as_ref()
                        .is_some_and(|conversation| {
                            conversation
                                .read(app)
                                .tested_composer()
                                .is_some_and(|view| {
                                    let (topic, pending) = view.read(app).tested_send_state(app);
                                    topic.is_some() && !pending
                                })
                        })
                })
        },
    );
    let before = ui.debug_bounds(ROW).unwrap();
    let media = ui.debug_bounds(CARD).unwrap();
    let dimensions = media.size;
    let bubble = ui.debug_bounds("history-media-bubble").unwrap();
    assert_eq!(
        (media.left(), media.right()),
        (bubble.left(), bubble.right())
    );
    assert!((dimensions.width - px(215.)).abs() <= px(1.));
    assert!((dimensions.height - px(430.)).abs() <= px(1.));
    assert_eq!(bubble.size.width, dimensions.width);
    let photo = |ui: &mut VisualTestContext| {
        ui.read(|app| {
            client
                .read(app)
                .conversation
                .as_ref()
                .map(|conversation| conversation.read(app).tested_photo(app))
        })
    };
    let caption = ui
        .debug_bounds(CAPTION)
        .expect("подпись сохранила выделяемый текст");
    assert!(caption.top() >= media.bottom() && caption.left() > media.left());
    assert!(ui.debug_bounds("history-media-time").is_none());
    until(
        ui,
        "фото появилось в ленте до клика",
        |ui| ui.debug_bounds("history-attachment-preview").is_some(),
    );
    assert_eq!(counts.downloads.load(Ordering::SeqCst), 1);
    assert_eq!(ui.debug_bounds(CARD).unwrap().size, dimensions);
    let baseline = counts.requests.load(Ordering::SeqCst);

    click(ui, CARD);
    until(
        ui,
        "оригинал виден в просмотре",
        |ui| {
            photo(ui) == Some((true, true, true)) && ui.debug_bounds("media-viewer-image").is_some()
        },
    );
    assert_eq!(counts.requests.load(Ordering::SeqCst), baseline);
    assert_eq!(counts.downloads.load(Ordering::SeqCst), 1);
    let cached_path = original(profile.path());

    ui.simulate_keystrokes("escape");
    until(ui, "Escape закрыл фото", |ui| {
        photo(ui) == Some((false, false, true))
    });
    until(
        ui,
        "миниатюра осталась на карточке",
        |ui| ui.debug_bounds("history-attachment-preview").is_some(),
    );
    assert_eq!(ui.debug_bounds(ROW).unwrap(), before);
    click(ui, CARD);
    until(
        ui,
        "повторный клик открыл фото из кэша",
        |ui| photo(ui) == Some((true, true, true)),
    );
    assert_eq!(counts.requests.load(Ordering::SeqCst), baseline);
    assert_eq!(counts.downloads.load(Ordering::SeqCst), 1);

    ui.simulate_keystrokes("escape");
    until(
        ui,
        "повторный просмотр закрыт",
        |ui| photo(ui) == Some((false, false, true)),
    );
    std::fs::remove_file(&cached_path).unwrap();
    assert!(!cached_path.exists());
    ui.simulate_event(KeyUpEvent {
        keystroke: Keystroke::parse("enter").unwrap(),
    });
    until(
        ui,
        "фокус вернулся к карточке, Core скачал пропавшую копию",
        |ui| photo(ui) == Some((true, true, true)),
    );
    assert_eq!(counts.requests.load(Ordering::SeqCst), baseline + 1);
    assert_eq!(counts.downloads.load(Ordering::SeqCst), 2);
    assert!(original(profile.path()).is_file());
    assert!(
        counts
            .live
            .send(RecoverySignal::Event(json!({
                "schema_version": 1, "uuid": Uuid::from_u128(91),
                "epoch_generation": "local", "epoch_version": 2,
                "project_id": PROJECT, "user_uuid": USER,
                "object_type": "file", "action": "deleted",
                "payload": {"kind": "file.deleted", "uuid": FILE},
            })))
            .is_ok()
    );
    until(
        ui,
        "событие удаления скрыло фото и миниатюру",
        |ui| photo(ui) == Some((false, false, false)) && ui.debug_bounds(ROW).is_some(),
    );
    assert_eq!(counts.downloads.load(Ordering::SeqCst), 2);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Подгоняет бабл старого сообщения под декодированное фото одним скачиванием.
#[gpui::test]
fn photo_without_dimensions_uses_decoded_frame(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        media: Some(Fixture {
            omit_dimensions: true,
            ..Fixture::new()
        }),
        ..Received::default()
    });
    let counts = server.state.media.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "доступен чат с фото без размеров",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, CHAT_ROW);
    until(
        ui,
        "под баблом квадратного фото больше нет боковых полей",
        |ui| {
            ui.debug_bounds("history-attachment-preview").is_some()
                && ui
                    .debug_bounds(CARD)
                    .is_some_and(|card| card.size.width == px(430.) && card.size.height == px(430.))
        },
    );
    let media = ui.debug_bounds(CARD).unwrap();
    let bubble = ui.debug_bounds("history-media-bubble").unwrap();
    assert_eq!(
        (media.left(), media.right()),
        (bubble.left(), bubble.right())
    );
    assert_eq!(counts.downloads.load(Ordering::SeqCst), 1);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Укорачивает панораму до безопасной пропорции и оставляет её в пределах пузыря.
#[gpui::test]
fn extreme_photo_ratio_uses_bounded_frame(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        media: Some(Fixture {
            image_width: 10_000,
            image_height: 100,
            ..Fixture::new()
        }),
        ..Received::default()
    });
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "доступен синтетический чат",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, CHAT_ROW);
    until(
        ui,
        "панорама появилась в ленте",
        |ui| ui.debug_bounds("history-attachment-preview").is_some(),
    );

    let media = ui.debug_bounds(CARD).unwrap();
    let bubble = ui.debug_bounds("history-media-bubble").unwrap();
    assert_eq!(media.size.width, bubble.size.width);
    assert!(bubble.size.height >= media.size.height);
    assert_eq!(media.size.width, px(680.));
    assert!((media.size.height - px(170.)).abs() <= px(1.));
    assert!(media.size.height <= px(430.));

    let wide_width = media.size.width;
    ui.simulate_resize(size(px(920.), px(900.)));
    ui.run_until_parked();
    let narrow = ui.debug_bounds(CARD).unwrap();
    assert!(narrow.size.width < wide_width);
    assert!(narrow.size.width <= px(680.));
    assert!(narrow.size.height >= px(96.));
    assert!(narrow.size.height <= px(430.));
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Оставляет портрету собственную ширину, а карточке документа даёт место для имени.
#[gpui::test]
fn portrait_photo_and_document_keep_their_own_widths(cx: &mut TestAppContext) {
    let server = Server::serve(Received {
        media: Some(Fixture {
            document: true,
            image_width: 250,
            image_height: 1000,
            ..Fixture::new()
        }),
        ..Received::default()
    });
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "доступен чат с портретом и документом",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, CHAT_ROW);
    until(
        ui,
        "портрет и отдельный документ появились в ленте",
        |ui| {
            ui.debug_bounds("history-attachment-preview").is_some()
                && ui.debug_bounds(DOCUMENT_CARD).is_some()
        },
    );

    let photo = ui.debug_bounds(CARD).unwrap();
    let document = ui.debug_bounds(DOCUMENT_CARD).unwrap();
    let bubble = ui.debug_bounds("history-media-bubble").unwrap();
    assert!((photo.size.width - px(107.5)).abs() <= px(1.), "{photo:?}");
    assert_eq!(document.size.width, px(242.));
    assert!(photo.bottom() <= document.top());
    assert!(document.left() >= bubble.left() && document.right() <= bubble.right());
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Показывает первый кадр видео до клика и открывает проигрыватель из того же кэша.
#[cfg(target_os = "macos")]
#[gpui::test]
fn video_attachment_shows_poster_and_plays_from_core_cache(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::serve(Received {
        media: Some(Fixture {
            video: true,
            omit_dimensions: true,
            ..Fixture::new()
        }),
        ..Received::default()
    });
    let counts = server.state.media.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "доступен синтетический чат",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, CHAT_ROW);
    until(
        ui,
        "первый кадр виден до клика",
        |ui| {
            ui.debug_bounds("history-video-preview").is_some()
                && ui
                    .debug_bounds(CARD)
                    .is_some_and(|card| (card.size.width / 2. - card.size.height).abs() <= px(1.))
        },
    );
    let media = ui.debug_bounds(CARD).unwrap();
    let bubble = ui.debug_bounds("history-media-bubble").unwrap();
    let time = ui.debug_bounds("history-media-time").unwrap();
    assert_eq!(
        (media.left(), media.right(), media.bottom()),
        (bubble.left(), bubble.right(), bubble.bottom())
    );
    assert!(time.bottom() < media.bottom() && time.right() < media.right());
    assert!((media.size.width / 2. - media.size.height).abs() <= px(1.));
    assert!(ui.debug_bounds(CAPTION).is_none());
    assert_eq!(counts.downloads.load(Ordering::SeqCst), 1);
    let playing = |ui: &VisualTestContext| {
        ui.read(|app| {
            client
                .read(app)
                .conversation
                .as_ref()
                .is_some_and(|view| view.read(app).tested_video_open())
        })
    };
    assert!(!playing(ui));
    click(ui, CARD);
    until(
        ui,
        "файл передан проигрывателю после клика",
        |ui| playing(ui),
    );
    assert_eq!(counts.downloads.load(Ordering::SeqCst), 1);
    assert!(
        counts
            .live
            .send(RecoverySignal::Event(json!({
                "schema_version": 1, "uuid": Uuid::from_u128(91),
                "epoch_generation": "local", "epoch_version": 2,
                "project_id": PROJECT, "user_uuid": USER,
                "object_type": "file", "action": "deleted",
                "payload": {"kind": "file.deleted", "uuid": FILE},
            })))
            .is_ok()
    );
    until(ui, "отзыв закрывает проигрыватель", |ui| !playing(ui));
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

/// Проверяет, что портрет и три других кадра образуют цельный пузырь при двух ширинах окна.
#[gpui::test]
fn media_album_fills_bubble_and_keeps_caption_below(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::serve(Received {
        media: Some(Fixture {
            album: true,
            ..Fixture::new()
        }),
        ..Received::default()
    });
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) =
        cx.add_window_view(|_, cx| Client::new(Options::default(), runtime.clone(), cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(1200.)));
    until(
        ui,
        "доступен синтетический чат с альбомом",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, CHAT_ROW);
    until(
        ui,
        "альбом и подпись отрисованы",
        |ui| ui.debug_bounds(CAPTION).is_some(),
    );

    let check_album = |ui: &mut VisualTestContext| {
        let [left, top, middle, bottom] = [
            CARD,
            "history-attachment-00000000-0000-0000-0000-000000000048-1",
            "history-attachment-00000000-0000-0000-0000-000000000048-2",
            "history-attachment-00000000-0000-0000-0000-000000000048-3",
        ]
        .map(|selector| ui.debug_bounds(selector).unwrap());
        let bubble = ui.debug_bounds("history-media-bubble").unwrap();
        let caption = ui.debug_bounds(CAPTION).unwrap();
        assert_eq!((left.left(), top.right()), (bubble.left(), bubble.right()));
        assert_eq!(left.top(), top.top());
        assert_eq!(left.bottom(), bottom.bottom());
        assert!(left.size.height <= px(521.));
        assert_eq!(top.left() - left.right(), px(2.));
        assert_eq!(middle.top() - top.bottom(), px(2.));
        assert_eq!(bottom.top() - middle.bottom(), px(2.));
        assert!(caption.top() >= left.bottom() && caption.left() > left.left());
        bubble.size.width
    };
    let wide = check_album(ui);
    ui.simulate_resize(size(px(920.), px(1000.)));
    ui.run_until_parked();
    assert!(check_album(ui) < wide);
    assert_eq!(
        futures::executor::block_on(runtime.shutdown()),
        RuntimeExit::Clean
    );
}

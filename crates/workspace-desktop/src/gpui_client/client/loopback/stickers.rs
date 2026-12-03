//! Проверяет каталог, отправку и картинку стикера в рабочем окне через HTTPS.

use super::*;
use crate::gpui_client::runtime::WorkerServices;
use sha2::{Digest, Sha256};
use workspace_core::{
    auth::{SessionSnapshot, SessionStatus},
    storage::DeliveryStatus,
};

const ID: &str = "10000000-0000-4000-8000-000000000910";
const CATALOG: &str = "/api/workspace/v1/messenger/stickers/";
const IMPORT: &str = "/api/workspace/v1/messenger/stickers/actions/import_archive/invoke";
const IAM: &str = "/api/core/v1/iam/clients/default/actions/introspect";
const EMOJI_TAB: &str = "composer-emoji-tab";
const STICKER_TAB: &str = "composer-stickers-tab";
const PICKER: &str = "composer-sticker-picker";
const TILE: &str = "sticker-select-10000000-0000-4000-8000-000000000910";
const PREVIEW: &str = "sticker-preview-10000000-0000-4000-8000-000000000910";
const FAVORITE: &str = "sticker-favorite-10000000-0000-4000-8000-000000000910";
const EDIT: &str = "sticker-admin-10000000-0000-4000-8000-000000000910";
const DELETE: &str = "sticker-delete-10000000-0000-4000-8000-000000000910";
const STICKER_MESSAGE: &str = "history-sticker-message";
const IMAGE: &str = "history-sticker-image-10000000-0000-4000-8000-000000000910";
const HISTORY_LOADING: &str = "history-sticker-loading-10000000-0000-4000-8000-000000000910";
const UNAVAILABLE: &str = "history-sticker-unavailable-10000000-0000-4000-8000-000000000910";
const ARCHIVE: &[u8] =
    b"PK\x05\x06\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00";

/// Возвращает карточку и фиксирует фактические доставки медиа и сообщения.
#[derive(Default)]
pub(super) struct Fixture {
    history: Mutex<Option<Value>>, // Единственное серверное сообщение со стикером.
    posted_public_id: Mutex<Option<Uuid>>, // UUID размещения, рассчитанный по отправленному каноническому UUID.
    held_post: Mutex<Option<oneshot::Receiver<()>>>, // Удерживает первую квитанцию.
    reject_post: AtomicBool,               // Отклоняет следующую проверяемую отправку.
    held_card: Mutex<Option<oneshot::Receiver<()>>>, // Задерживает проверку карточки истории.
    held_catalog: Mutex<Option<oneshot::Receiver<()>>>, // Задерживает обновление списка «Все».
    card_requests: AtomicUsize,            // Число начатых проверок отдельной карточки.
    downloads: AtomicUsize,                // Сколько авторизованных ответов с PNG запросил клиент.
    media_requests: AtomicUsize,           // Все GET медиа, в том числе условные и отклонённые.
    favorite: AtomicBool,                  // Персональная запись избранного на сервере.
    deleted: AtomicBool, // Удалённая карточка пропадает из каталога, но не из сообщения.
}

impl Fixture {
    /// Перехватывает только каталог, его разрешение и относящуюся к тесту отправку.
    pub(super) fn handles(&self, request: &Request<Incoming>) -> bool {
        let path = request.uri().path();
        path == IAM
            || path.starts_with(CATALOG)
            || (path == MESSAGES
                && (request.method() == Method::POST
                    || (query_value(request, "stream_uuid") == Some(STREAM)
                        && self.history.lock().unwrap().is_some())))
    }

    /// Проверяет тему и возвращает карточку, кадры или принятую строку разговора.
    pub(super) async fn response(
        &self,
        request: Request<Incoming>,
        user: &str,
    ) -> Response<Full<Bytes>> {
        assert_eq!(user, USER);
        let card_path = format!("{CATALOG}{ID}");
        let media_path = format!("{card_path}/actions/download");
        let star_path = format!("{card_path}/actions/star/invoke");
        let mut card = json!({
            "id": ID, "title": "Панда", "alt_text": "Панда машет лапой",
            "category": "sticker", "emoji": [], "tags": [],
            "is_favorite": self.favorite.load(Ordering::SeqCst),
            "media": {"format": "png", "url": media_path, "width": 1, "height": 1},
        });
        match (request.method(), request.uri().path()) {
            (&Method::GET, CATALOG) => {
                if query_value(&request, "favorite") != Some("true") {
                    let held = self.held_catalog.lock().unwrap().take();
                    if let Some(release) = held {
                        let _ = release.await;
                    }
                }
                let gone = self.deleted.load(Ordering::SeqCst);
                json_response(StatusCode::OK, if gone { json!([]) } else { json!([card]) })
            }
            (&Method::GET, IAM) => json_response(
                StatusCode::OK,
                json!({"project_id": PROJECT, "user_info": {"uuid": USER},
                    "permissions": ["workspace.sticker_catalog.manage"]}),
            ),
            (&Method::GET, path) if path == card_path => {
                let held = self.held_card.lock().unwrap().take();
                self.card_requests.fetch_add(1, Ordering::SeqCst);
                if let Some(release) = held {
                    let _ = release.await;
                }
                if self.deleted.load(Ordering::SeqCst) {
                    json_response(StatusCode::NOT_FOUND, Value::Null)
                } else {
                    json_response(StatusCode::OK, card)
                }
            }
            (&Method::GET, path) if path == media_path => {
                self.media_requests.fetch_add(1, Ordering::SeqCst);
                if self.deleted.load(Ordering::SeqCst) {
                    return json_response(StatusCode::NOT_FOUND, Value::Null);
                }
                let etag = format!("\"{:x}\"", Sha256::digest(AVATAR_PNG));
                if request
                    .headers()
                    .get(header::IF_NONE_MATCH)
                    .and_then(|value| value.to_str().ok())
                    == Some(etag.as_str())
                {
                    return Response::builder()
                        .status(StatusCode::NOT_MODIFIED)
                        .header(header::ETAG, etag)
                        .body(Full::new(Bytes::new()))
                        .unwrap();
                }
                self.downloads.fetch_add(1, Ordering::SeqCst);
                Response::builder()
                    .header(header::CONTENT_TYPE, "image/png")
                    .header(header::ETAG, etag)
                    .body(Full::new(Bytes::from_static(AVATAR_PNG)))
                    .unwrap()
            }
            (&Method::POST, path) if path == star_path => {
                self.favorite.store(true, Ordering::SeqCst);
                json_response(StatusCode::OK, Value::Null)
            }
            (&Method::POST, IMPORT) => {
                assert!(
                    request.headers()[header::CONTENT_TYPE]
                        .to_str()
                        .unwrap()
                        .starts_with("multipart/form-data; boundary=")
                );
                let bytes = request.into_body().collect().await.unwrap().to_bytes();
                let name = b"name=\"archive\"; filename=\"stickers.zip\"";
                assert!(bytes.windows(name.len()).any(|part| part == name));
                assert!(bytes.windows(ARCHIVE.len()).any(|part| part == ARCHIVE));
                json_response(
                    StatusCode::OK,
                    json!({"created": 1, "duplicates": 0,
                    "items": [{"client_id": ID, "file": "panda.png", "status": "created",
                        "sticker_uuid": ID}]}),
                )
            }
            (&Method::PUT, path) if path == card_path => {
                let bytes = request.into_body().collect().await.unwrap().to_bytes();
                let patch: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(patch, json!({"title": "Новая панда", "category": "gif"}));
                card["title"] = patch["title"].clone();
                card["category"] = patch["category"].clone();
                json_response(StatusCode::OK, card)
            }
            (&Method::DELETE, path) if path == card_path => {
                self.deleted.store(true, Ordering::SeqCst);
                Response::builder()
                    .status(StatusCode::NO_CONTENT)
                    .body(Full::new(Bytes::new()))
                    .unwrap()
            }
            (&Method::POST, MESSAGES) => {
                let bytes = request.into_body().collect().await.unwrap().to_bytes();
                let post: Value = serde_json::from_slice(&bytes).unwrap();
                assert_eq!(post["stream_uuid"], STREAM);
                assert_eq!(post["topic_uuid"], TOPIC);
                assert_eq!(
                    post["payload"]["content"],
                    format!("![sticker](urn:sticker:{ID})")
                );
                let canonical = post["uuid"].as_str().unwrap();
                let id = Uuid::new_v5(&Uuid::parse_str(TOPIC).unwrap(), canonical.as_bytes());
                *self.posted_public_id.lock().unwrap() = Some(id);
                let mut row = direct_message(id, TOPIC, 1);
                row["payload"] = post["payload"].clone();
                let held = self.held_post.lock().unwrap().take();
                if let Some(release) = held {
                    let _ = release.await;
                }
                if self.reject_post.load(Ordering::SeqCst) {
                    return json_response(StatusCode::BAD_REQUEST, Value::Null);
                }
                *self.history.lock().unwrap() = Some(row.clone());
                json_response(StatusCode::CREATED, row)
            }
            (&Method::GET, MESSAGES) => {
                let history = self.history.lock().unwrap();
                json_response(StatusCode::OK, json!([history.as_ref().unwrap()]))
            }
            _ => json_response(StatusCode::NOT_FOUND, Value::Null),
        }
    }
}

/// Подтверждает формат ZIP и частичной правки поверх обычной авторизации Desktop.
#[test]
fn sticker_admin_sends_multipart_and_updates_only_changed_fields() {
    use workspace_core::messenger::stickers::{StickerCategory, StickerUpdateBody};

    let server = Server::serve(Received {
        stickers: Some(Fixture::default()),
        ..Received::default()
    });
    let profile = tempfile::tempdir().unwrap();
    let (runtime, _events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    futures::executor::block_on(async {
        runtime.ready().await.unwrap();
        runtime
            .request(|services| async move {
                let session = active_session(&services).await;
                let id = Uuid::parse_str(ID).unwrap();
                let catalog = services.messenger.stickers(&services.sync);
                assert!(catalog.can_manage(&session).await.unwrap());
                let imported = catalog
                    .import_archive(&session, "stickers.zip", ARCHIVE.to_vec())
                    .await
                    .unwrap();
                assert_eq!(imported.created, 1);
                assert_eq!(imported.items[0].sticker_uuid, id);
                let card = catalog
                    .update(
                        &session,
                        id,
                        StickerUpdateBody {
                            title: Some("Новая панда".into()),
                            category: Some(StickerCategory::Gif),
                            ..StickerUpdateBody::default()
                        },
                    )
                    .await
                    .unwrap();
                assert_eq!(card.category, StickerCategory::Gif);
                assert_eq!(card.title, "Новая панда");
            })
            .await
            .unwrap();
    });
}

/// Проверяет одну загрузку оригинала и отсутствие GET после повторного открытия профиля.
#[test]
fn sticker_media_uses_saved_bytes_without_http_after_restart() {
    let server = Server::serve(Received {
        stickers: Some(Fixture::default()),
        ..Received::default()
    });
    let fixture = server.state.stickers.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    futures::executor::block_on(async {
        let (runtime, _events) = start_runtime(profile.path(), account.clone());
        runtime.ready().await.unwrap();
        let card = runtime
            .request(|services| async move {
                let session = active_session(&services).await;
                let catalog = services.messenger.stickers(&services.sync);
                let card = catalog
                    .get(&session, Uuid::parse_str(ID).unwrap())
                    .await
                    .unwrap();
                let (first, second) = tokio::join!(
                    catalog.download(&session, &card),
                    catalog.download(&session, &card)
                );
                assert_eq!(first.unwrap().bytes, AVATAR_PNG);
                assert_eq!(second.unwrap().bytes, AVATAR_PNG);
                card
            })
            .await
            .unwrap();
        assert_eq!(fixture.downloads.load(Ordering::SeqCst), 1);
        assert_eq!(fixture.media_requests.load(Ordering::SeqCst), 1);
        assert_eq!(runtime.shutdown().await, RuntimeExit::Clean);

        let (runtime, _events) = start_runtime(profile.path(), account);
        runtime.ready().await.unwrap();
        runtime
            .request(|services| async move {
                let session = active_session(&services).await;
                let catalog = services.messenger.stickers(&services.sync);
                let local = catalog
                    .open_cached(&session, card.id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(local.bytes, AVATAR_PNG);
                assert_eq!(
                    catalog.download(&session, &card).await.unwrap().bytes,
                    AVATAR_PNG
                );
            })
            .await
            .unwrap();
        assert_eq!(fixture.card_requests.load(Ordering::SeqCst), 1);
        assert_eq!(fixture.media_requests.load(Ordering::SeqCst), 1);
        assert_eq!(runtime.shutdown().await, RuntimeExit::Clean);
    });
}

/// Проверяет стикер до и после квитанции, сохранение черновика и удаление из каталога.
#[gpui::test]
fn sticker_picker_sends_a_separate_message_and_history_renders_it(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let (release, gate) = oneshot::channel();
    let server = Server::serve(Received {
        stickers: Some(Fixture {
            held_post: Mutex::new(Some(gate)),
            ..Fixture::default()
        }),
        ..Received::default()
    });
    let fixture = server.state.stickers.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) = cx.add_window_view(|_, cx| Client::new(Options::default(), runtime, cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
        app.write_to_clipboard(ClipboardItem::new_string(MARKER.to_owned()));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(ui, "личка в каталоге", |ui| {
        ui.debug_bounds(CHAT_ROW).is_some()
    });
    click(ui, CHAT_ROW);
    until(ui, "кнопка каталога в поле", |ui| {
        ui.debug_bounds("composer-stickers").is_some()
            && ui.read(|app| {
                client.read(app).conversation.as_ref().is_some_and(|view| {
                    view.read(app).tested_composer().is_some_and(|composer| {
                        composer.read(app).tested_send_state(app).0.is_some()
                    })
                })
            })
    });
    click(ui, "workspace-composer-editor");
    ui.simulate_keystrokes("secondary-v");
    click(ui, "composer-stickers");
    until(
        ui,
        "вкладка стикеров общей панели",
        |ui| ui.debug_bounds(STICKER_TAB).is_some(),
    );
    click(ui, STICKER_TAB);
    until(
        ui,
        "карточка и авторизованное превью",
        |ui| ui.debug_bounds(PREVIEW).is_some(),
    );
    click(ui, FAVORITE);
    until(
        ui,
        "сервер принял добавление в избранное",
        |ui| fixture.favorite.load(Ordering::SeqCst) && ui.debug_bounds(TILE).is_some(),
    );
    click(ui, TILE);
    let sticker_id = Uuid::parse_str(ID).unwrap();
    until(
        ui,
        "стикер появился в истории до подтверждения отправки",
        |ui| {
            let Some(posted) = *fixture.posted_public_id.lock().unwrap() else {
                return false;
            };
            ui.debug_bounds(IMAGE).is_some()
                && ui.read(|app| {
                    client.read(app).conversation.as_ref().is_some_and(|view| {
                        let view = view.read(app);
                        matches!(view.tested_sticker_outbox(sticker_id).as_slice(), [(id, DeliveryStatus::Waiting | DeliveryStatus::Sending)] if *id == posted)
                            && view.tested_sticker_row_count(posted) == 1
                    })
                })
        },
    );
    let posted = fixture.posted_public_id.lock().unwrap().unwrap();
    assert!(fixture.history.lock().unwrap().is_none());
    assert_eq!(fixture.media_requests.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.card_requests.load(Ordering::SeqCst), 0);
    assert_sticker_layout(ui);
    ui.read(|app| {
        let view = client.read(app).conversation.as_ref().unwrap().read(app);
        let composer = view.tested_composer().unwrap().read(app);
        assert!(!composer.tested_sticker_picker_open());
        assert_eq!(composer.draft(app), MARKER);
    });
    release.send(()).unwrap();
    until(
        ui,
        "история приняла серверное сообщение",
        |ui| {
            let id = fixture
                .history
                .lock()
                .unwrap()
                .as_ref()
                .map(|message| Uuid::parse_str(message["uuid"].as_str().unwrap()).unwrap());
            id == Some(posted)
                && {
                    ui.read(|app| {
                        client.read(app).conversation.as_ref().is_some_and(|view| {
                            let view = view.read(app);
                            view.can_reveal_message(posted)
                                && view.tested_sticker_outbox(sticker_id).is_empty()
                                && view.tested_sticker_row_count(posted) == 1
                        })
                    })
                }
                && ui.debug_bounds(IMAGE).is_some()
        },
    );
    assert_sticker_layout(ui);

    click(ui, "composer-stickers");
    until(
        ui,
        "вкладка стикеров при повторном открытии",
        |ui| ui.debug_bounds(STICKER_TAB).is_some(),
    );
    click(ui, STICKER_TAB);
    until(ui, "IAM разрешил управление", |ui| {
        ui.debug_bounds("sticker-manage").is_some()
            && ui.debug_bounds(TILE).is_some()
            && ui.read(|app| {
                let view = client.read(app).conversation.as_ref().unwrap().read(app);
                view.tested_composer()
                    .unwrap()
                    .read(app)
                    .tested_sticker_management_ready(app)
            })
    });
    click(ui, "sticker-manage");
    until(
        ui,
        "управление показало карточку",
        |ui| ui.debug_bounds(EDIT).is_some(),
    );
    click(ui, EDIT);
    until(ui, "редактор открыл карточку", |ui| {
        ui.debug_bounds(DELETE).is_some()
    });
    click(ui, DELETE);
    assert!(!fixture.deleted.load(Ordering::SeqCst));
    until(
        ui,
        "запрошено подтверждение удаления",
        |ui| ui.debug_bounds("sticker-confirm-delete").is_some(),
    );
    click(ui, "sticker-confirm-delete");
    until(
        ui,
        "удалённый стикер заменился заглушкой в истории",
        |ui| fixture.deleted.load(Ordering::SeqCst) && ui.debug_bounds(UNAVAILABLE).is_some(),
    );
    assert_eq!(
        ui.debug_bounds(UNAVAILABLE),
        ui.debug_bounds(STICKER_MESSAGE)
    );
    assert_sticker_layout(ui);
}

/// Оставляет локальный кадр единственной строки после подтверждённого отказа отправки.
#[gpui::test]
fn rejected_sticker_keeps_cached_image_and_failed_status(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::serve(Received {
        stickers: Some(Fixture {
            reject_post: AtomicBool::new(true),
            ..Fixture::default()
        }),
        ..Received::default()
    });
    let fixture = server.state.stickers.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) = cx.add_window_view(|_, cx| Client::new(Options::default(), runtime, cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(ui, "личка в каталоге", |ui| {
        ui.debug_bounds(CHAT_ROW).is_some()
    });
    click(ui, CHAT_ROW);
    until(
        ui,
        "композеру доступна отправка стикеров",
        |ui| {
            ui.debug_bounds("composer-stickers").is_some()
                && read_composer(ui, &client, |composer, app| {
                    composer.tested_send_state(app).0.is_some()
                }) == Some(true)
        },
    );
    click(ui, "composer-stickers");
    until(
        ui,
        "панель открыта для отправки",
        |ui| ui.debug_bounds(STICKER_TAB).is_some(),
    );
    click(ui, STICKER_TAB);
    until(ui, "стикер готов к выбору", |ui| {
        sticker_tile(ui, &client, false) == Some((true, true))
    });
    click(ui, TILE);
    let sticker_id = Uuid::parse_str(ID).unwrap();
    until(
        ui,
        "отклонённая строка показывает локальный кадр и статус ошибки",
        |ui| {
            let Some(rejected) = *fixture.posted_public_id.lock().unwrap() else {
                return false;
            };
            ui.debug_bounds(IMAGE).is_some()
                && ui.read(|app| {
                    client.read(app).conversation.as_ref().is_some_and(|view| {
                        let view = view.read(app);
                        view.tested_sticker_outbox(sticker_id)
                            == vec![(rejected, DeliveryStatus::Rejected(Some(400)))]
                            && view.tested_sticker_row_count(rejected) == 1
                    })
                })
        },
    );
    assert!(fixture.history.lock().unwrap().is_none());
    assert_eq!(fixture.media_requests.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.card_requests.load(Ordering::SeqCst), 0);
    assert_sticker_layout(ui);
}

/// Возвращает готовые плитки в вкладку, фильтр и вновь открытый пикер при задержке каталога.
#[gpui::test]
fn sticker_picker_keeps_warm_previews_between_tabs_filters_and_reopen(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let server = Server::serve(Received {
        stickers: Some(Fixture::default()),
        ..Received::default()
    });
    let fixture = server.state.stickers.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) = cx.add_window_view(|_, cx| Client::new(Options::default(), runtime, cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(ui, "личка в каталоге", |ui| {
        ui.debug_bounds(CHAT_ROW).is_some()
    });
    click(ui, CHAT_ROW);
    until(
        ui,
        "композеру доступна отправка стикеров",
        |ui| {
            ui.debug_bounds("composer-stickers").is_some()
                && ui.read(|app| {
                    client.read(app).conversation.as_ref().is_some_and(|view| {
                        view.read(app).tested_composer().is_some_and(|composer| {
                            composer.read(app).tested_send_state(app).0.is_some()
                        })
                    })
                })
        },
    );
    click(ui, "composer-stickers");
    until(ui, "две вкладки общей панели", |ui| {
        ui.debug_bounds(STICKER_TAB).is_some()
    });
    let emoji = ui.debug_bounds(EMOJI_TAB).expect("вкладка эмодзи");
    let stickers = ui.debug_bounds(STICKER_TAB).expect("вкладка стикеров");
    let popup = ui.debug_bounds(PICKER).expect("общая панель");
    assert!((emoji.size.width - stickers.size.width).abs() <= px(1.));
    assert!(emoji.size.width + stickers.size.width >= popup.size.width - px(20.));

    click(ui, STICKER_TAB);
    until(ui, "первый показ превью", |ui| {
        ui.debug_bounds(PREVIEW).is_some()
    });
    assert_eq!(fixture.downloads.load(Ordering::SeqCst), 1);
    let (release, gate) = oneshot::channel();
    *fixture.held_catalog.lock().unwrap() = Some(gate);
    click(ui, EMOJI_TAB);
    until(ui, "показаны эмодзи", |ui| {
        read_composer(ui, &client, |composer, _| {
            composer.tested_sticker_picker_open() && !composer.tested_sticker_tab_active()
        }) == Some(true)
    });
    click(ui, STICKER_TAB);
    until(
        ui,
        "стикер показан после переключения вкладки",
        |ui| sticker_tile(ui, &client, false) == Some((true, true)),
    );

    click(ui, FAVORITE);
    until(ui, "сервер принял избранное", |_| {
        fixture.favorite.load(Ordering::SeqCst)
    });
    click(ui, "sticker-filter-Favorites");
    until(ui, "избранный стикер показан", |ui| {
        sticker_tile(ui, &client, true) == Some((true, true))
    });
    click(ui, "sticker-filter-All");
    until(
        ui,
        "стикер показан после возврата в список Все",
        |ui| sticker_tile(ui, &client, false) == Some((true, true)),
    );

    ui.simulate_keystrokes("escape");
    until(ui, "панель закрылась", |ui| {
        read_composer(ui, &client, |composer, _| {
            composer.tested_sticker_picker_open()
        }) == Some(false)
    });
    click(ui, "composer-stickers");
    until(ui, "панель снова открылась", |ui| {
        read_composer(ui, &client, |composer, _| {
            composer.tested_sticker_picker_open()
        }) == Some(true)
    });
    click(ui, STICKER_TAB);
    until(
        ui,
        "стикер показан в заново открытом пикере",
        |ui| sticker_tile(ui, &client, false) == Some((true, true)),
    );
    assert_eq!(fixture.downloads.load(Ordering::SeqCst), 1);
    let _ = release.send(());
}

/// Использует дисковый оригинал после перезапуска, затем переиспользует готовый кадр при возврате в историю.
#[gpui::test]
fn warm_sticker_history_uses_cache_without_card_or_media_http(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let message = Uuid::from_u128(911);
    let mut row = direct_message(message, TOPIC, 1);
    row["author_uuid"] = json!(PEER);
    row["payload"]["content"] = json!(format!("![sticker](urn:sticker:{ID})"));
    let server = Server::serve(Received {
        stickers: Some(Fixture {
            history: Mutex::new(Some(row)),
            ..Fixture::default()
        }),
        ..Received::default()
    });
    let fixture = server.state.stickers.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let account = saved_account(&server, USER, Uuid::nil());
    futures::executor::block_on(async {
        let (runtime, _events) = start_runtime(profile.path(), account.clone());
        runtime.ready().await.unwrap();
        runtime
            .request(|services| async move {
                let session = active_session(&services).await;
                let api = services.messenger.stickers(&services.sync);
                let card = api
                    .get(&session, Uuid::parse_str(ID).unwrap())
                    .await
                    .unwrap();
                api.download(&session, &card).await.unwrap();
            })
            .await
            .unwrap();
        assert_eq!(runtime.shutdown().await, RuntimeExit::Clean);
    });
    assert_eq!(fixture.media_requests.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.card_requests.load(Ordering::SeqCst), 1);
    let (release, gate) = oneshot::channel();
    *fixture.held_card.lock().unwrap() = Some(gate);
    let (runtime, events) = start_runtime(profile.path(), account);
    let (client, ui) = cx.add_window_view(|_, cx| Client::new(Options::default(), runtime, cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "личка с входящим стикером в каталоге",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, CHAT_ROW);
    until(
        ui,
        "копия видна сразу из дискового кэша",
        |ui| ui.debug_bounds(IMAGE).is_some(),
    );
    assert!(ui.debug_bounds(HISTORY_LOADING).is_none());
    assert_sticker_layout(ui);

    ui.update(|_, app| {
        let view = client.read(app).conversation.as_ref().unwrap().clone();
        view.update(app, |view, cx| view.reload(&view.address().clone(), cx));
    });
    until(
        ui,
        "при возврате в историю видна та же строка с готовым кадром",
        |ui| {
            ui.debug_bounds(IMAGE).is_some()
                && ui.read(|app| {
                    client.read(app).conversation.as_ref().is_some_and(|view| {
                        let view = view.read(app);
                        view.has_access() && view.tested_sticker_row_count(message) == 1
                    })
                })
        },
    );
    assert_eq!(fixture.card_requests.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.media_requests.load(Ordering::SeqCst), 1);
    let _ = release.send(());
}

/// Читает настоящий композер. GPUI может сохранять границы элементов закрытой вкладки.
fn read_composer<T>(
    ui: &mut VisualTestContext,
    client: &Entity<Client>,
    read: impl FnOnce(&crate::gpui_client::composer::Composer, &gpui::App) -> T,
) -> Option<T> {
    ui.read(|app| {
        let view = client.read(app).conversation.as_ref()?.read(app);
        let composer = view.tested_composer()?.read(app);
        Some(read(composer, app))
    })
}

/// Проверяет карточку и готовый кадр только в выбранном фильтре активной вкладки.
fn sticker_tile(
    ui: &mut VisualTestContext,
    client: &Entity<Client>,
    favorites: bool,
) -> Option<(bool, bool)> {
    read_composer(ui, client, |composer, app| {
        composer.tested_sticker_picker_tile(Uuid::parse_str(ID).unwrap(), favorites, app)
    })?
}

/// Открывает свежий профиль с готовым входящим стикером на сервере.
#[gpui::test]
fn loaded_sticker_history_has_image_and_time_without_bubble(cx: &mut TestAppContext) {
    cx.update(bind_keys);
    let mut row = direct_message(Uuid::from_u128(911), TOPIC, 1);
    row["author_uuid"] = json!(PEER);
    row["payload"]["content"] = json!(format!("![sticker](urn:sticker:{ID})"));
    let server = Server::serve(Received {
        stickers: Some(Fixture {
            history: Mutex::new(Some(row)),
            ..Fixture::default()
        }),
        ..Received::default()
    });
    let fixture = server.state.stickers.as_ref().unwrap();
    let profile = tempfile::tempdir().unwrap();
    let (runtime, events) =
        start_runtime(profile.path(), saved_account(&server, USER, Uuid::nil()));
    let (client, ui) = cx.add_window_view(|_, cx| Client::new(Options::default(), runtime, cx));
    ui.update(|_, app| {
        let subscription = events.attach(&client, app, Client::handle_runtime);
        client.update(app, |client, cx| client.attach(subscription, cx));
    });
    ui.simulate_resize(size(px(1440.), px(900.)));
    until(
        ui,
        "личка с входящим стикером в каталоге",
        |ui| ui.debug_bounds(CHAT_ROW).is_some(),
    );
    click(ui, CHAT_ROW);
    until(
        ui,
        "загруженное изображение входящего стикера",
        |ui| ui.debug_bounds(IMAGE).is_some(),
    );
    assert_eq!(fixture.card_requests.load(Ordering::SeqCst), 1);
    assert_eq!(fixture.media_requests.load(Ordering::SeqCst), 1);
    assert_sticker_layout(ui);
}

/// Проверяет ограниченный размер области и положение времени без фона обычного сообщения.
fn assert_sticker_layout(ui: &mut VisualTestContext) {
    let sticker = ui.debug_bounds(STICKER_MESSAGE).expect("область стикера");
    let time = ui
        .debug_bounds("history-media-time")
        .expect("плашка времени");
    assert!(sticker.size.width <= px(160.) && sticker.size.height <= px(160.));
    assert!(time.left() >= sticker.left() && time.top() >= sticker.top());
    assert!(time.right() < sticker.right() && time.bottom() < sticker.bottom());
    assert!(ui.debug_bounds("message-bubble-surface").is_none());
}

/// Читает настоящий каталог и проверяет медиа и право управления тестовых входов.
#[test]
#[ignore = "Нужны WORKSPACE_TEST_* и доступ к выделенному Workspace"]
fn sticker_catalog_is_available_on_the_test_workspace() {
    use workspace_core::messenger::stickers::StickerListQuery;

    for account in ['A', 'B'] {
        let profile = tempfile::tempdir().unwrap();
        let (runtime, _events) =
            super::stand_scenario::start_stand_account(profile.path(), account);
        let (has_media, can_manage) = futures::executor::block_on(async {
            runtime.ready().await.expect("Вход в тестовый Workspace");
            runtime
                .request(|services| async move {
                    let session = active_session(&services).await;
                    let catalog = services.messenger.stickers(&services.sync);
                    let page = catalog
                        .list(
                            &session,
                            StickerListQuery {
                                page_limit: Some(1),
                                ..StickerListQuery::default()
                            },
                        )
                        .await
                        .expect("Чтение каталога стикеров");
                    if let Some(card) = page.items.first() {
                        let card = catalog
                            .get(&session, card.id)
                            .await
                            .expect("Чтение отдельной карточки");
                        let media = catalog
                            .download(&session, &card)
                            .await
                            .expect("Авторизованная загрузка изображения");
                        assert!(!media.bytes.is_empty(), "Медиа из каталога пустое");
                    }
                    let can_manage = catalog
                        .can_manage(&session)
                        .await
                        .expect("Проверка разрешения управления в IAM");
                    (!page.items.is_empty(), can_manage)
                })
                .await
                .expect("Запрос к рабочему потоку")
        });
        println!(
            "Тестовый аккаунт {account}: стикер доступен={has_media}, управление={can_manage}"
        );
    }
}

/// Ждёт восстановления входа после запуска рабочего потока и берёт текущую сессию.
async fn active_session(services: &WorkerServices) -> SessionSnapshot {
    tokio::time::timeout(TIMEOUT, async {
        loop {
            if let Some(session) = services
                .auth
                .snapshot()
                .into_iter()
                .find(|session| session.status == SessionStatus::Active)
            {
                return session;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("Активный тестовый вход")
}

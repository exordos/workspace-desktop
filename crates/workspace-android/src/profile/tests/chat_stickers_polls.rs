//! Проверяет каталог стикеров и отправку опросов через Android API на локальном HTTPS.

use super::*;
use crate::{
    chat_conversation::{
        ChatMessageDelivery, ChatMessageEntry, ChatStickerCategory, ChatStickerQuery,
    },
    sections::{SectionReadError, SectionWriteError},
};
use workspace_core::runtime::EventSource;

const PUBLIC_POLL: &str = "00000000-0000-0000-0000-000000000082";
const PUBLIC_QUESTION: &str = "00000000-0000-0000-0000-000000000083";
const PUBLIC_OPTION: &str = "00000000-0000-0000-0000-000000000084";
const MISSING_VOTER: &str = "00000000-0000-0000-0000-000000000085";
const STICKER: &str = "00000000-0000-0000-0000-000000000081";
const STICKERS: &str = "/api/workspace/v1/messenger/stickers/";
const MESSAGES: &str = "/api/workspace/v1/messenger/messages/";
const GIF: &[u8] = b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00\xff\xff\xff!\xf9\x04\x01\x00\x00\x00\x00,\x00\x00\x00\x00\x01\x00\x01\x00\x00\x02\x02D\x01\x00;";

/// Держит принятую форму, серверный выбор и личное избранное аккаунта A.
#[derive(Default)]
pub(super) struct Fixture {
    public_poll: bool,     // Неперсональный сценарий со списком имён.
    favorite: AtomicBool,  // Меняется только по команде аккаунта A.
    data: Mutex<Messages>, // Снимок точных отправленных реквизитов и счётчики.
}

/// Серверная сторона мутаций в пределах одного локального сценария.
#[derive(Default)]
struct Messages {
    poll: Option<Value>,    // Первый запрос, принятый до ответа 503.
    poll_posts: usize,      // Число попыток с той же формой.
    voted: bool,            // Подтверждённое сервером состояние выбора.
    directory_reads: usize, // Чтение имён только после разрешения списка.
    voters_reads: usize,    // Анонимный опрос не должен вызвать этот запрос.
    sticker: Option<Value>, // Подтверждённая строка из обычной очереди.
}

impl Fixture {
    /// Выдаёт оригинал только по точному каталожному маршруту и подтверждённому владельцу.
    pub(super) fn raster(&self, path: &str, user: &str) -> Option<&'static [u8]> {
        (user == A && path == format!("{STICKERS}{STICKER}/actions/download")).then_some(GIF)
    }

    /// Реализует только договорённые каталожные операции и одно размещение каждого сообщения.
    pub(super) fn respond(
        &self,
        method: &str,
        path: &str,
        query: &str,
        user: &str,
        payload: &Value,
    ) -> Option<(&'static str, Value)> {
        if path.starts_with(STICKERS) {
            let card = || {
                json!({
                    "id":STICKER,"title":"Test GIF","alt_text":"Test drawing","emoji":[],"tags":[],
                    "category":"gif","media":{"format":"gif","url":format!("{STICKERS}{STICKER}/actions/download"),"width":1,"height":1},
                    "is_favorite":self.favorite.load(Ordering::SeqCst)
                })
            };
            return Some(match (method, path) {
                ("GET", STICKERS) if user == A => {
                    assert!(query.contains("category=gif") && query.contains("page_limit=30"));
                    ("200 OK", json!([card()]))
                }
                ("GET", STICKERS) if user == B => ("200 OK", json!([])),
                ("GET", path) if user == A && path == format!("{STICKERS}{STICKER}") => {
                    ("200 OK", card())
                }
                ("POST", path)
                    if user == A && path == format!("{STICKERS}{STICKER}/actions/star/invoke") =>
                {
                    self.favorite.store(true, Ordering::SeqCst);
                    ("200 OK", Value::Null)
                }
                _ => ("403 Forbidden", Value::Null),
            });
        }
        if user == A && method == "GET" {
            if path == format!("/api/workspace/v1/users/{B}") {
                self.data.lock().unwrap().directory_reads += 1;
                return Some(("200 OK", json!({"uuid":B,"username":"Bob"})));
            }
            if path == format!("/api/workspace/v1/users/{MISSING_VOTER}") {
                self.data.lock().unwrap().directory_reads += 1;
                return Some(("404 Not Found", Value::Null));
            }
            if self.public_poll
                && path == MESSAGES
                && query.contains(&format!("topic_uuid={TOPIC}"))
            {
                return Some(("200 OK", json!([public_poll_row()])));
            }
            if path == format!("{MESSAGES}{PUBLIC_POLL}/poll_voters/") {
                assert!(self.public_poll);
                assert!(query.contains(&format!("question_uuid={PUBLIC_QUESTION}")));
                assert!(query.contains(&format!("option_uuid={PUBLIC_OPTION}")));
                self.data.lock().unwrap().voters_reads += 1;
                return Some(("200 OK", json!([{"uuid":B},{"uuid":MISSING_VOTER}])));
            }
        }
        if user != A || !path.starts_with(MESSAGES) {
            return None;
        }
        let mut data = self.data.lock().unwrap();
        if method == "POST" && path == MESSAGES {
            assert_eq!(payload["stream_uuid"], CHAT);
            assert_eq!(payload["topic_uuid"], TOPIC);
            match payload["payload"]["kind"].as_str() {
                Some("poll") => {
                    data.poll_posts += 1;
                    if let Some(first) = &data.poll {
                        assert_eq!(first, payload);
                        return Some(("201 Created", poll_row(first, data.voted)));
                    }
                    data.poll = Some(payload.clone());
                    return Some(("503 Service Unavailable", Value::Null));
                }
                Some("markdown") => {
                    let sticker = STICKER.parse().unwrap();
                    let body = payload["payload"]["content"].as_str().unwrap();
                    assert_eq!(
                        workspace_core::messenger::sticker_reference::standalone_sticker_id(body),
                        Some(sticker)
                    );
                    let row = message_row(payload);
                    data.sticker = Some(row.clone());
                    return Some(("201 Created", row));
                }
                _ => return None,
            }
        }
        if method == "GET"
            && path == MESSAGES
            && query.contains("page_marker=")
            && query.contains("sort_dir=asc")
            && query.contains(&format!("topic_uuid={TOPIC}"))
        {
            let rows: Vec<_> = data
                .poll
                .iter()
                .map(|poll| poll_row(poll, data.voted))
                .chain(data.sticker.iter().cloned())
                .collect();
            return Some(("200 OK", json!(rows)));
        }
        if let Some(poll) = data.poll.as_ref() {
            let id = public_id(poll);
            if method == "POST" && path == format!("{MESSAGES}{id}/actions/vote/invoke") {
                let question = &poll["payload"]["questions"][0];
                assert_eq!(payload["question_uuid"], question["uuid"]);
                assert_eq!(payload["option_uuid"], question["options"][0]["uuid"]);
                assert_eq!(payload["selected"], true);
                let row = poll_row(poll, true);
                data.voted = true;
                return Some(("200 OK", row));
            }
            if method == "GET" && path == format!("{MESSAGES}{id}/poll_voters/") {
                data.voters_reads += 1;
                return Some(("403 Forbidden", Value::Null));
            }
            if method == "GET" && path == format!("{MESSAGES}{id}") {
                return Some(("200 OK", poll_row(poll, data.voted)));
            }
        }
        None
    }
}

/// Вычисляет публичный идентификатор из настоящего протокола размещения Core.
fn public_id(payload: &Value) -> uuid::Uuid {
    uuid::Uuid::new_v5(
        &TOPIC.parse().unwrap(),
        payload["uuid"].as_str().unwrap().as_bytes(),
    )
}

/// Возвращает серверный ответ создания с точным подтверждённым владельцем.
fn message_row(payload: &Value) -> Value {
    json!({
        "uuid":public_id(payload),"stream_uuid":CHAT,"topic_uuid":TOPIC,"project_id":PROJECT,
        "user_uuid":A,"author_uuid":A,"source_name":"native","created_at":"2026-10-14T12:01:00Z",
        "payload":payload["payload"],"read":true,
    })
}

/// Добавляет серверный персональный снимок, не меняя опубликованную форму.
fn poll_row(payload: &Value, voted: bool) -> Value {
    let mut row = message_row(payload);
    let question = &payload["payload"]["questions"][0];
    let option = question["options"][0]["uuid"].as_str().unwrap();
    let votes = if voted {
        json!([{"question_uuid":question["uuid"],"option_uuids":[option]}])
    } else {
        json!([])
    };
    row["poll_state"] = json!({
        "revision":if voted {2} else {1},"is_closed":false,"voter_count":u32::from(voted),
        "questions":[{"question_uuid":question["uuid"],"option_counts":{(option):u32::from(voted)}}],
        "my_votes":votes,
    });
    row
}

/// Возвращает опубликованный опрос, история которого допускает просмотр участников.
fn public_poll_row() -> Value {
    json!({
        "uuid":PUBLIC_POLL, "stream_uuid":CHAT, "topic_uuid":TOPIC, "project_id":PROJECT,
        "user_uuid":A,"author_uuid":A,"source_name":"native","created_at":"2026-10-14T12:01:00Z",
        "payload":{"kind":"poll","is_anonymous":false,"results_visibility":"always","questions":[{
            "uuid":PUBLIC_QUESTION,"text":"When?","options":[{"uuid":PUBLIC_OPTION,"text":"Today"}]
        }]},
        "poll_state":{"revision":1,"is_closed":false,"voter_count":2,"my_votes":[],
            "questions":[{"question_uuid":PUBLIC_QUESTION,"option_counts":{(PUBLIC_OPTION):2}}]}
    })
}

/// Ограничивает ожидание, пока текущая проекция истории не опубликует нужные данные.
async fn wait_for_row(
    chat: &crate::ChatConversation,
    predicate: impl Fn(&ChatMessageEntry) -> bool,
) -> ChatMessageEntry {
    timeout(Duration::from_secs(8), async {
        loop {
            let snapshot = chat.next().await.unwrap().unwrap();
            if let Some(row) = snapshot.rows.into_iter().find(&predicate) {
                return row;
            }
        }
    })
    .await
    .unwrap()
}

/// Проверяет каталог, проверенный GIF, личное избранное и отображение отправки из очереди.
#[tokio::test]
async fn chat_stickers_are_scoped_and_reach_the_confirmed_history() {
    let remote = Arc::new(FixtureReviewState {
        chat_extras: Some(Fixture::default()),
        ..Default::default()
    });
    let (origin, server, _) =
        serve_sections_with_state(FixtureDelays::default(), remote.clone()).await;
    let folder = tempfile::tempdir().unwrap();
    let profile = open_fixture(folder.path(), Arc::<TestSecrets>::default());
    profile.restore().await.unwrap();
    let a = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let chat = profile
        .open_chat_conversation(a.owner, a.generation, CHAT.into(), Some(TOPIC.into()))
        .await
        .unwrap();
    let query = || ChatStickerQuery {
        query: Some("test".into()),
        favorite_only: false,
        category: Some(ChatStickerCategory::Gif),
        page_marker: None,
    };
    let page = chat.list_chat_stickers(query()).await.unwrap();
    assert_eq!(page.items.len(), 1);
    assert_eq!(page.items[0].id, STICKER);
    assert!(!page.items[0].favorite);
    let image = chat.load_chat_sticker(STICKER.into()).await.unwrap();
    assert_eq!(image.content_type, "image/gif");
    assert_eq!(image.bytes, GIF);
    chat.set_chat_sticker_favorite(STICKER.into(), true)
        .await
        .unwrap();
    assert!(chat.list_chat_stickers(query()).await.unwrap().items[0].favorite);
    let services = profile.services().unwrap();
    let (release_worker, ready) = tokio::sync::watch::channel(true);
    let session = services.auth.snapshot().into_iter().next().unwrap();
    // Включаем штатную очередь напрямую: фикстура проверяет HTTPS, у неё нет WebSocket.
    let worker = tokio::spawn(async move {
        services
            .source
            .run_session(services.sync.clone(), session, ready)
            .await;
    });
    let id = chat.send_chat_sticker(STICKER.into()).await.unwrap();
    let row = wait_for_row(&chat, |row| {
        row.id == id && row.delivery == ChatMessageDelivery::Confirmed
    })
    .await;
    assert_eq!(row.sticker_id.as_deref(), Some(STICKER));
    assert!(
        remote
            .chat_extras
            .as_ref()
            .unwrap()
            .data
            .lock()
            .unwrap()
            .sticker
            .is_some()
    );

    drop(release_worker);
    worker.abort();
    let b = sign_in(&profile, &origin, "bob", None).await;
    chat.stop();
    let b_chat = profile
        .open_chat_conversation(b.owner, b.generation, CHAT.into(), Some(TOPIC.into()))
        .await
        .unwrap();
    assert!(
        b_chat
            .list_chat_stickers(query())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    assert!(matches!(
        b_chat.load_chat_sticker(STICKER.into()).await,
        Err(SectionReadError::NotFound)
    ));
    assert!(matches!(
        chat.load_chat_sticker(STICKER.into()).await,
        Err(SectionReadError::StaleSession)
    ));
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Повторяет ту же форму после 503 и проверяет голос без раскрытия участников анонимного опроса.
#[tokio::test]
async fn chat_poll_retries_same_placement_and_keeps_voters_private() {
    let remote = Arc::new(FixtureReviewState {
        chat_extras: Some(Fixture::default()),
        ..Default::default()
    });
    let (origin, server, _) =
        serve_sections_with_state(FixtureDelays::default(), remote.clone()).await;
    let folder = tempfile::tempdir().unwrap();
    let profile = open_fixture(folder.path(), Arc::<TestSecrets>::default());
    profile.restore().await.unwrap();
    let a = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let chat = profile
        .open_chat_conversation(
            a.owner.clone(),
            a.generation,
            CHAT.into(),
            Some(TOPIC.into()),
        )
        .await
        .unwrap();
    assert!(chat.next().await.unwrap().unwrap().polls_available);
    let poll = chat
        .prepare_chat_poll("When?".into(), vec!["Today".into(), "Tomorrow".into()])
        .await
        .unwrap();
    assert!(matches!(
        chat.send_chat_poll(poll.clone()).await,
        Err(SectionWriteError::UnknownOutcome)
    ));
    chat.stop();
    assert!(matches!(
        chat.send_chat_poll(poll.clone()).await,
        Err(SectionWriteError::StaleSession)
    ));
    let other = profile
        .open_chat_conversation(
            a.owner.clone(),
            a.generation,
            ALT_CHAT.into(),
            Some(ALT_TOPIC.into()),
        )
        .await
        .unwrap();
    assert!(matches!(
        other.send_chat_poll(poll.clone()).await,
        Err(SectionWriteError::StaleSession)
    ));
    let b = sign_in(&profile, &origin, "bob", None).await;
    let foreign = profile
        .open_chat_conversation(b.owner, b.generation, CHAT.into(), Some(TOPIC.into()))
        .await
        .unwrap();
    assert!(matches!(
        foreign.send_chat_poll(poll.clone()).await,
        Err(SectionWriteError::StaleSession)
    ));
    let chat = profile
        .open_chat_conversation(
            a.owner.clone(),
            a.generation,
            CHAT.into(),
            Some(TOPIC.into()),
        )
        .await
        .unwrap();
    let id = chat.send_chat_poll(poll.clone()).await.unwrap();
    assert_eq!(chat.send_chat_poll(poll.clone()).await.unwrap(), id);
    let prepared = poll;
    let row = wait_for_row(&chat, |row| row.id == id && row.poll.is_some()).await;
    let poll = row.poll.unwrap();
    assert!(poll.can_vote);
    let question = &poll.questions[0];
    let option = &question.options[0];
    assert_eq!(question.text, "When?");
    assert!(!option.selected && !option.can_inspect_voters);
    chat.vote_in_chat_poll(id.clone(), question.id.clone(), option.id.clone(), true)
        .await
        .unwrap();
    let updated = wait_for_row(&chat, |row| {
        row.id == id
            && row
                .poll
                .as_ref()
                .is_some_and(|poll| poll.questions[0].options[0].selected)
    })
    .await;
    assert!(!updated.poll.unwrap().questions[0].options[0].can_inspect_voters);
    assert!(matches!(
        chat.load_chat_poll_voters(id, question.id.clone(), option.id.clone(), None)
            .await,
        Err(SectionReadError::NotFound)
    ));
    {
        let data = remote.chat_extras.as_ref().unwrap().data.lock().unwrap();
        assert_eq!(data.poll_posts, 2);
        assert!(data.voted);
        assert_eq!(data.voters_reads, 0);
        assert_eq!(data.directory_reads, 0);
    }
    profile.logout(a.owner, a.generation).await.unwrap();
    let same_owner = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let relogged = profile
        .open_chat_conversation(
            same_owner.owner,
            same_owner.generation,
            CHAT.into(),
            Some(TOPIC.into()),
        )
        .await
        .unwrap();
    assert!(matches!(
        relogged.send_chat_poll(prepared).await,
        Err(SectionWriteError::StaleSession)
    ));
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Читает имена под исходным допуском и прерывает справочник при закрытии экрана.
#[tokio::test]
async fn non_anonymous_poll_names_require_live_placement_and_route() {
    let remote = Arc::new(FixtureReviewState {
        chat_extras: Some(Fixture {
            public_poll: true,
            ..Default::default()
        }),
        ..Default::default()
    });
    let delays = FixtureDelays::default();
    let (origin, server, _) = serve_sections_with_state(delays.clone(), remote.clone()).await;
    let folder = tempfile::tempdir().unwrap();
    let profile = open_fixture(folder.path(), Arc::<TestSecrets>::default());
    profile.restore().await.unwrap();
    let a = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let chat = profile
        .open_chat_conversation(a.owner, a.generation, CHAT.into(), Some(TOPIC.into()))
        .await
        .unwrap();
    let pending = |chat: Arc<crate::ChatConversation>| async move {
        chat.load_chat_poll_voters(
            PUBLIC_POLL.into(),
            PUBLIC_QUESTION.into(),
            PUBLIC_OPTION.into(),
            None,
        )
        .await
    };
    let page = pending(chat.clone()).await.unwrap();
    assert_eq!(page.voters.len(), 2);
    assert_eq!(page.voters[0].id, B);
    assert_eq!(page.voters[0].name.as_deref(), Some("Bob"));
    assert_eq!(page.voters[1].id, MISSING_VOTER);
    assert!(page.voters[1].name.is_none());
    assert!(page.next_page_marker.is_none());
    let (waiting, resume) = delay_fixture_request(&delays, format!("/api/workspace/v1/users/{B}"));
    let load = tokio::spawn(pending(chat.clone()));
    timeout(Duration::from_secs(5), waiting)
        .await
        .unwrap()
        .unwrap();
    chat.stop();
    assert!(matches!(
        timeout(Duration::from_secs(5), load)
            .await
            .unwrap()
            .unwrap(),
        Err(SectionReadError::StaleSession)
    ));
    let _ = resume.send(());
    profile.shutdown().await.unwrap();
    server.abort();
}

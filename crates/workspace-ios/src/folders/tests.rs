//! Проверяет состав папки, скрытие недоступных тем и срок жизни мобильной подписки.

use std::{
    future::Future,
    sync::Arc,
    task::{Context, Poll, Waker},
    time::Duration,
};

use workspace_core::{
    bootstrap::chat_catalog,
    messenger::{
        MessengerSource,
        catalog::{Topic, TopicMetadata},
        folders::{ChatType, FolderItem, FolderKind},
    },
    runtime::Runtime,
    storage::Storage,
    sync::Sync,
};

use crate::{
    MobileAuth,
    history::HistoryServices,
    profile_runtime::ProfileRuntime,
    session::tests::{auth, sign_in},
};

use super::*;

const DIRECT: &str = "00000000-0000-0000-0000-000000000010";
const CHANNEL: &str = "00000000-0000-0000-0000-000000000020";
const HIDDEN: &str = "00000000-0000-0000-0000-000000000030";
const TOPIC: &str = "00000000-0000-0000-0000-000000000040";
const FOLDER: &str = "00000000-0000-0000-0000-000000000050";

/// Создаёт строку каталога, с которой тест проверит состав папки и тип маршрута.
fn chat(id: &str, direct: bool) -> Chat {
    Chat {
        id: id.parse().unwrap(),
        name: id.into(),
        direct,
        topics: vec![Topic {
            id: TOPIC.parse().unwrap(),
            name: "Тема".into(),
            metadata: TopicMetadata {
                unread_count: Some(0),
                ..Default::default()
            },
        }],
        metadata: Default::default(),
    }
}

/// Создаёт серверную связь с идентификатором, отличным от UUID разговора.
fn item(id: &str, pinned: bool) -> FolderItem {
    let stream_id: Uuid = id.parse().unwrap();
    FolderItem {
        id: Uuid::from_u128(stream_id.as_u128() + 1),
        stream_id,
        chat_type: if id == DIRECT {
            ChatType::Private
        } else {
            ChatType::Stream
        },
        pinned_at: pinned.then(|| "2026-01-01T10:00:00Z".into()),
        order_index: None,
        unread_count: 7,
        active_unread_count: 3,
        passive_unread_count: 4,
        created_at: String::new(),
        updated_at: String::new(),
    }
}

/// Проверяет, что после отзыва темы она исчезает даже при доступном снимке превью с прежней темой.
#[test]
fn filters_hidden_stream_preserves_order_and_revokes_exact_topic() {
    let auth = auth();
    let owner = sign_in(&auth, "alice");
    let generation = auth.snapshot()[0].generation;
    let mut snapshot = FolderSnapshot {
        owner: owner.clone(),
        generation,
        folders: Some(vec![Folder {
            id: FOLDER.parse().unwrap(),
            kind: FolderKind::Custom,
            title: "Работа".into(),
            unread_count: 3,
            background_color_value: None,
            created_at: String::new(),
            updated_at: String::new(),
            items: vec![item(DIRECT, false), item(HIDDEN, true), item(CHANNEL, true)],
        }]),
        chats: vec![chat(DIRECT, true), chat(CHANNEL, false)],
        all_chats_unread: None,
        needs_refresh: false,
    };
    let scope = HistoryScope {
        stream_id: CHANNEL.parse().unwrap(),
        topic_id: Some(TOPIC.parse().unwrap()),
    };
    assert!(topic_visible(&snapshot, scope));
    assert!(!topic_visible(
        &snapshot,
        HistoryScope {
            stream_id: DIRECT.parse().unwrap(),
            ..scope
        }
    ));
    assert!(!topic_visible(
        &snapshot,
        HistoryScope {
            topic_id: None,
            ..scope
        }
    ));
    let ready = project(&snapshot, &[chat(HIDDEN, false)]);
    assert_eq!(ready.owner, owner.into());
    assert_eq!(ready.generation, generation.0);
    assert_eq!(ready.status, MobileFolderStatus::Ready);
    assert_eq!(ready.all_chats.unread, None);
    assert_eq!(ready.all_chats.rows[0].id, DIRECT);
    assert!(ready.all_chats.rows[0].item_id.is_none());
    assert!(!ready.all_chats.is_custom);
    assert!(!ready.all_chats.allows_pin);
    assert_eq!(ready.all_chats.rows[1].unread, None);
    let custom = ready.folders.unwrap().remove(0);
    assert_eq!(custom.unread, Some(3));
    assert!(custom.is_custom);
    assert!(custom.allows_pin);
    assert_eq!(custom.rows.len(), 2);
    assert_eq!(custom.rows[0].id, CHANNEL);
    assert!(custom.rows[0].pinned);
    assert_eq!(
        custom.rows[0].item_id,
        Some(item(CHANNEL, true).id.to_string())
    );
    assert_eq!(custom.rows[0].unread, Some(7));
    assert_eq!(custom.rows[0].topics[0].unread, Some(0));
    assert_eq!(custom.rows[1].kind, MobileFolderRowKind::Direct);
    assert!(custom.rows[1].topics.is_empty());

    snapshot.chats[1].topics.clear();
    snapshot.needs_refresh = true;
    let changed = project(&snapshot, &[chat(CHANNEL, false)]);
    assert_eq!(changed.status, MobileFolderStatus::NeedsRefresh);
    assert!(changed.all_chats.rows[1].topics.is_empty());
    assert!(!topic_visible(&snapshot, scope));
    snapshot.folders = None;
    assert_eq!(project(&snapshot, &[]).status, MobileFolderStatus::Pending);
    assert!(project(&snapshot, &[]).folders.is_none());
    snapshot.folders = Some(vec![]);
    assert_eq!(project(&snapshot, &[]).folders, Some(vec![]));
}

/// Проверяет, что владелец, поколение, повтор и закрытие остаются привязаны к подписке.
#[tokio::test]
async fn subscriptions_follow_owner_generation_and_close_pending_reader() {
    let auth = auth();
    let storage = Arc::new(Storage::in_memory().unwrap());
    let source = Arc::new(MessengerSource::new().unwrap());
    let sync = Arc::new(Sync::new(auth.clone(), storage.clone()));
    let (catalog, _startup) = chat_catalog(source.catalog(storage.clone()));
    let worker = ProfileRuntime::start(
        auth.clone(),
        source.catalog(storage.clone()),
        Runtime::new(sync.clone(), vec![]).unwrap(),
        None,
    )
    .unwrap();
    let folders = source.folders(storage);
    let mobile = MobileAuth::with_profile(
        auth.clone(),
        Some(worker),
        Some(HistoryServices {
            encryption: std::sync::Arc::new(
                workspace_core::messenger::encryption::MessageEncryption::new(std::sync::Arc::new(
                    workspace_core::messenger::encryption::store::StoredChatKeys::new(
                        workspace_core::messenger::encryption::store::MemoryChatKeyRecords::default(
                        ),
                    ),
                )),
            ),
            device_id: uuid::Uuid::new_v4(),
            read_executor: None,
            previews: None,
            source,
            sync,
            folders: folders.clone(),
        }),
    );
    let alice = sign_in(&auth, "alice");
    let boris = sign_in(&auth, "boris");
    let generation = |owner: &CoreOwnerContext| {
        auth.snapshot()
            .into_iter()
            .find(|session| &session.context == owner)
            .unwrap()
            .generation
    };

    let a = mobile
        .subscribe_to_folders(alice.clone().into(), generation(&alice).0)
        .unwrap();
    let b = MobileFolderSubscription::subscribe(
        &auth,
        folders,
        &catalog,
        boris.clone(),
        generation(&boris),
    )
    .unwrap();
    assert_eq!(a.next().await.unwrap().owner, alice.clone().into());
    assert_eq!(b.next().await.unwrap().owner, boris.clone().into());
    let alice_generation = generation(&alice);
    a.retry().unwrap();
    assert!(matches!(
        mobile.subscribe_to_folders(alice.clone().into(), alice_generation.0 + 1),
        Err(SessionError::SessionUnavailable)
    ));
    let invalid_create = || MobileFolderCommand::Create {
        id: FOLDER.into(),
        title: "   ".into(),
    };
    assert_eq!(
        a.execute(invalid_create()).await,
        Err(MobileFolderCommandError::InvalidTitle)
    );
    // Несуществующий канал отклоняется до обращения к серверу.
    let create_topic = || {
        mobile.create_mobile_topic(
            alice.clone().into(),
            alice_generation.0,
            CHANNEL.into(),
            TOPIC.into(),
            "Тема".into(),
        )
    };
    assert_eq!(
        create_topic().await,
        Err(crate::direct_chat::MobileDirectChatError::Rejected)
    );
    auth.logout(&alice.account_id).unwrap();
    assert_eq!(
        create_topic().await,
        Err(crate::direct_chat::MobileDirectChatError::StaleSession)
    );
    // Отозванная сессия прекращает команду до проверки названия и до обращения к сети.
    assert_eq!(
        a.execute(invalid_create()).await,
        Err(MobileFolderCommandError::StaleSession)
    );
    assert_eq!(a.next().await, None);
    assert_eq!(a.retry(), Err(SessionError::SessionUnavailable));
    let mut waiting = std::pin::pin!(b.next());
    assert!(matches!(
        waiting
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    ));
    b.close();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), waiting)
            .await
            .unwrap(),
        None
    );
    assert_eq!(b.retry(), Err(SessionError::Closed));
    mobile.close();
    assert_eq!(a.retry(), Err(SessionError::Closed));
}

/// Не показывает настройки без известных данных и применяет политику общего ядра.
#[test]
fn topic_notification_choices_require_known_server_modes() {
    let mut channel = chat(CHANNEL, false);
    let row = || FolderRow {
        chat: &channel,
        item: None,
    };
    assert!(
        project_row(&row(), None, "").topics[0]
            .notification_choices
            .is_empty()
    );
    channel.metadata.notification_mode = Some("muted".into());
    channel.topics[0].metadata.notification_mode = Some("default".into());
    let row = FolderRow {
        chat: &channel,
        item: None,
    };
    let topic = &project_row(&row, None, "").topics[0];
    assert_eq!(
        topic.notification_mode,
        Some(MobileTopicNotificationMode::Default)
    );
    assert_eq!(
        topic.notification_choices,
        vec![
            MobileTopicNotificationMode::Mute,
            MobileTopicNotificationMode::Default,
            MobileTopicNotificationMode::Unmute,
            MobileTopicNotificationMode::Follow
        ]
    );
    channel.topics[0].metadata.notification_mode = Some("future".into());
    let row = FolderRow {
        chat: &channel,
        item: None,
    };
    assert!(
        project_row(&row, None, "").topics[0]
            .notification_choices
            .is_empty()
    );
}

/// Параллельная команда той же темы отклоняется до завершения фонового запроса.
#[test]
fn notification_guard_is_scoped_and_released_after_worker_finishes() {
    let auth = auth();
    let owner = sign_in(&auth, "alice");
    let other = sign_in(&auth, "boris");
    let locks = Arc::new(Mutex::new(HashSet::new()));
    let key = (owner, CHANNEL.parse().unwrap(), TOPIC.parse().unwrap());
    let guard = TopicNotificationGuard::acquire(locks.clone(), key.clone()).unwrap();
    assert!(TopicNotificationGuard::acquire(locks.clone(), key.clone()).is_none());
    assert!(TopicNotificationGuard::acquire(locks.clone(), (other, key.1, key.2)).is_some());
    let (release, wait) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        wait.recv().unwrap();
        drop(guard);
    });
    assert!(TopicNotificationGuard::acquire(locks.clone(), key.clone()).is_none());
    release.send(()).unwrap();
    worker.join().unwrap();
    assert!(TopicNotificationGuard::acquire(locks, key).is_some());
}

/// Передаёт тему по умолчанию только для личного чата.
#[test]
fn direct_folder_row_exposes_confirmed_default_topic() {
    let mut direct = chat(DIRECT, true);
    direct.metadata.default_topic_id = Some(TOPIC.parse().unwrap());
    let row = FolderRow {
        chat: &direct,
        item: None,
    };
    assert_eq!(
        project_row(&row, None, "").default_topic_id.as_deref(),
        Some(TOPIC)
    );
    direct.direct = false;
    let row = FolderRow {
        chat: &direct,
        item: None,
    };
    assert_eq!(project_row(&row, None, "").default_topic_id, None);
}

/// Автор и цвет берутся только из актуального превью и доступной темы.
#[test]
fn projects_preview_author_and_safe_topic_color() {
    use workspace_core::{messenger::catalog::SidebarPreview, storage::HistoryTime};

    let own = Uuid::from_u128(123);
    let message = Uuid::from_u128(456);
    let mut channel = chat(CHANNEL, false);
    channel.metadata.last_message_id = Some(message);
    channel.topics[0].metadata.last_message_id = Some(message);
    channel.topics[0].metadata.color = Some(0x123456);
    let mut preview_chat = chat(CHANNEL, false);
    let preview = SidebarPreview {
        message_id: message,
        topic_id: TOPIC.parse().unwrap(),
        author_id: own,
        author_name: Some("Имя".into()),
        created_at: HistoryTime::parse("2026-10-13T10:02:00Z").unwrap(),
        text: "Текст".into(),
    };
    preview_chat.metadata.preview = Some(preview.clone());
    preview_chat.topics[0].metadata.preview = Some(preview);
    let project = |channel: &Chat, preview: &Chat| {
        project_row(
            &FolderRow {
                chat: channel,
                item: None,
            },
            Some(preview),
            &own.to_string(),
        )
    };
    let result = project(&channel, &preview_chat);
    assert_eq!(result.author, Some(MobilePreviewAuthor::Own));
    assert_eq!(result.topics[0].author, Some(MobilePreviewAuthor::Own));
    assert_eq!(result.topics[0].color, Some(0x123456));

    for preview in [
        &mut preview_chat.metadata.preview,
        &mut preview_chat.topics[0].metadata.preview,
    ] {
        let preview = preview.as_mut().unwrap();
        preview.author_id = Uuid::from_u128(789);
    }
    let result = project(&channel, &preview_chat);
    assert_eq!(
        result.author,
        Some(MobilePreviewAuthor::Named {
            name: "Имя".into()
        })
    );
    assert_eq!(result.topics[0].author, result.author);
    preview_chat.metadata.preview.as_mut().unwrap().author_name = None;
    preview_chat.topics[0]
        .metadata
        .preview
        .as_mut()
        .unwrap()
        .author_name = None;
    preview_chat.metadata.preview.as_mut().unwrap().author_id = Uuid::nil();
    preview_chat.topics[0]
        .metadata
        .preview
        .as_mut()
        .unwrap()
        .author_id = Uuid::nil();
    let result = project(&channel, &preview_chat);
    assert_eq!(result.author, None);
    assert_eq!(result.topics[0].author, None);
    assert_eq!(
        project_row(
            &FolderRow {
                chat: &channel,
                item: None
            },
            Some(&preview_chat),
            &Uuid::nil().to_string()
        )
        .author,
        None
    );

    preview_chat.metadata.preview.as_mut().unwrap().author_name = Some("Имя".into());
    preview_chat.topics[0]
        .metadata
        .preview
        .as_mut()
        .unwrap()
        .author_name = Some("Имя".into());
    preview_chat.metadata.preview.as_mut().unwrap().message_id = Uuid::new_v4();
    preview_chat.topics[0]
        .metadata
        .preview
        .as_mut()
        .unwrap()
        .topic_id = Uuid::new_v4();
    channel.topics[0].metadata.color = Some(0x1000000);
    let result = project(&channel, &preview_chat);
    assert_eq!(result.author, None);
    assert_eq!(result.topics[0].author, None);
    assert_eq!(result.topics[0].color, None);
    channel.topics.clear();
    let result = project(&channel, &preview_chat);
    assert!(result.topics.is_empty());
    assert_eq!(result.author, None);
}

/// Передаёт UUID собеседника только для личного чата с известным сотрудником.
#[test]
fn avatar_peer_id_is_only_projected_for_direct_chats() {
    let peer = Uuid::from_u128(100);
    let mut direct = chat(DIRECT, true);
    direct.metadata.direct_peer_id = Some(peer);
    let mut channel = chat(CHANNEL, false);
    channel.metadata.direct_peer_id = Some(peer);
    assert_eq!(
        project_row(
            &FolderRow {
                chat: &direct,
                item: None
            },
            None,
            ""
        )
        .peer_id,
        Some(peer.to_string())
    );
    assert_eq!(
        project_row(
            &FolderRow {
                chat: &channel,
                item: None
            },
            None,
            ""
        )
        .peer_id,
        None
    );
    direct.metadata.direct_peer_id = None;
    assert_eq!(
        project_row(
            &FolderRow {
                chat: &direct,
                item: None
            },
            None,
            ""
        )
        .peer_id,
        None
    );
}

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

/// Создаёт серверную связь. Идентификатор совпадает со стримом только в фикстуре.
fn item(id: &str, pinned: bool) -> FolderItem {
    let stream_id = id.parse().unwrap();
    FolderItem {
        id: stream_id,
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
    assert_eq!(ready.all_chats.rows[1].unread, None);
    let custom = ready.folders.unwrap().remove(0);
    assert_eq!(custom.unread, Some(3));
    assert_eq!(custom.rows.len(), 2);
    assert_eq!(custom.rows[0].id, CHANNEL);
    assert!(custom.rows[0].pinned);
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
    )
    .unwrap();
    let folders = source.folders(storage);
    let mobile = MobileAuth::with_profile(
        auth.clone(),
        Some(worker),
        Some(HistoryServices {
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
    auth.logout(&alice.account_id).unwrap();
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

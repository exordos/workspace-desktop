//! Проверяет снимки личных чатов, смену поколения и закрытие мобильной подписки.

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
        catalog::{ChatMetadata, MessagePreview, SidebarPreview, SidebarPreviewBody},
    },
    runtime::Runtime,
    storage::{HistoryTime, Storage},
    sync::Sync,
};

use crate::{
    MobileAuth,
    profile_runtime::ProfileRuntime,
    session::tests::{auth, sign_in},
};

use super::*;

/// Создаёт строку каталога, с которой тест проверит мобильную проекцию.
fn chat(name: &str, direct: bool, body: SidebarPreviewBody) -> Chat {
    let mut chat = Chat {
        id: "00000000-0000-0000-0000-000000000001".parse().unwrap(),
        name: name.into(),
        direct,
        topics: vec![],
        metadata: ChatMetadata::default(),
    };
    chat.metadata.preview = Some(SidebarPreview {
        message_id: "00000000-0000-0000-0000-000000000002".parse().unwrap(),
        topic_id: "00000000-0000-0000-0000-000000000003".parse().unwrap(),
        author_id: "00000000-0000-0000-0000-000000000004".parse().unwrap(),
        author_name: None,
        created_at: HistoryTime::parse("2026-10-13T10:02:00Z").unwrap(),
        text: body,
    });
    chat
}

/// Кэш личных чатов остаётся при загрузке и отказе, а старые поколения не видны.
#[test]
fn projects_only_current_direct_chats_and_keeps_cached_rows() {
    let auth = auth();
    let owner = sign_in(&auth, "alice");
    let generation = auth.snapshot()[0].generation;
    let summary = MessagePreview::from(
        "Meet Alice: at noon notes:details (https://private.test) href=custom://private.test mailto:private@test URN:secret:v2:bad",
    );
    let encrypted = SidebarPreviewBody::Encrypted {
        key_id: "00000000-0000-0000-0000-000000000010".parse().unwrap(),
        ciphertext: "private ciphertext".into(),
        owner: owner.clone(),
        stream_id: "00000000-0000-0000-0000-000000000011".parse().unwrap(),
    };
    let mut list = ChatList {
        generation,
        chats: Some(Arc::new([
            chat("Борис", true, SidebarPreviewBody::Summary(summary)),
            chat("Канал", false, "Другой текст".into()),
            chat("Скрытый текст", true, encrypted),
        ])),
        status: ChatListStatus::Loading,
    };
    let initial = project(&owner, generation, Some(&list));
    assert_eq!(initial.owner, owner.clone().into());
    assert_eq!(initial.generation, generation.0);
    assert_eq!(initial.status, MobileChatListStatus::Loading);
    let rows = initial.rows.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].title, "Борис");
    assert_eq!(
        rows[0].preview.as_deref(),
        Some("Meet Alice: at noon notes:details")
    );
    assert_eq!(
        rows[0].last_message_at.as_deref(),
        Some("2026-10-13T10:02:00.000000Z")
    );
    assert_eq!(rows[1].preview, None);

    list.status = ChatListStatus::Failed;
    let failed = project(&owner, generation, Some(&list));
    assert_eq!(failed.status, MobileChatListStatus::Failed);
    assert_eq!(failed.rows, Some(rows));

    let stale = project(&owner, SessionGeneration(generation.0 + 1), Some(&list));
    assert_eq!(stale.status, MobileChatListStatus::Loading);
    assert!(stale.rows.is_none());
}

/// Пустое состояние показывается только после подтверждения полного ответа.
#[test]
fn only_ready_catalog_confirms_empty_list() {
    let auth = auth();
    let owner = sign_in(&auth, "alice");
    let generation = auth.snapshot()[0].generation;
    let mut list = ChatList {
        generation,
        chats: Some(Arc::new([chat("Канал", false, "Текст".into())])),
        status: ChatListStatus::Loading,
    };
    assert!(project(&owner, generation, Some(&list)).rows.is_none());
    list.status = ChatListStatus::Failed;
    assert!(project(&owner, generation, Some(&list)).rows.is_none());
    list.status = ChatListStatus::Ready;
    assert_eq!(project(&owner, generation, Some(&list)).rows, Some(vec![]));
}

/// Повтор отклоняет старое поколение, а выход и закрытие завершают ожидающие подписки.
#[tokio::test]
async fn closing_profile_or_revoking_session_ends_catalog_read() {
    let auth = auth();
    let source = MessengerSource::new().unwrap();
    let storage = Arc::new(Storage::in_memory().unwrap());
    let realtime =
        Runtime::new(Arc::new(Sync::new(auth.clone(), storage.clone())), vec![]).unwrap();
    let worker =
        ProfileRuntime::start(auth.clone(), source.catalog(storage), realtime, None).unwrap();
    let mobile = MobileAuth::with_profile(auth.clone(), Some(worker), None);
    let owner = sign_in(&auth, "alice");
    let generation = auth.snapshot()[0].generation.0;
    let context = OwnerContext::from(owner.clone());

    assert_eq!(
        mobile
            .retry_chat_list(context.clone(), generation + 1)
            .await,
        Err(SessionError::SessionUnavailable)
    );
    let old = mobile
        .subscribe_to_chat_list(context.clone(), generation)
        .unwrap();
    assert_eq!(old.next().await.unwrap().generation, generation);
    auth.logout(&owner.account_id).unwrap();
    assert!(old.next().await.is_none());
    assert!(matches!(
        mobile.subscribe_to_chat_list(context.clone(), generation),
        Err(SessionError::SessionUnavailable)
    ));

    sign_in(&auth, "alice");
    let generation = auth.snapshot()[0].generation.0;
    let current = mobile
        .subscribe_to_chat_list(context.clone(), generation)
        .unwrap();
    let snapshot = current.next().await.unwrap();
    assert_eq!(snapshot.generation, generation);
    let mut next = std::pin::pin!(current.next());
    let _ = next.as_mut().poll(&mut Context::from_waker(Waker::noop()));
    mobile.close();
    assert_eq!(next.await, None);
    assert_eq!(
        mobile.retry_chat_list(context, generation).await,
        Err(SessionError::Closed)
    );
}

/// Закрытие одной подписки завершает чтение, даже когда Bootstrap больше ничего не публикует.
#[tokio::test]
async fn closes_pending_catalog_subscription() {
    let auth = auth();
    let owner = sign_in(&auth, "alice");
    let generation = auth.snapshot()[0].generation;
    let source = MessengerSource::new().unwrap();
    let (catalog, _startup) = chat_catalog(source.catalog(Arc::new(Storage::in_memory().unwrap())));
    let subscription =
        MobileChatListSubscription::subscribe(&auth, &catalog, owner, generation).unwrap();
    assert_eq!(
        subscription.next().await.unwrap().status,
        MobileChatListStatus::Loading
    );
    let mut waiting = std::pin::pin!(subscription.next());
    assert!(matches!(
        waiting
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop())),
        Poll::Pending
    ));
    subscription.close();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), waiting)
            .await
            .unwrap(),
        None
    );
}

//! Проверяет защищённый Android-маршрут, локальный конверт и отзыв разрешения.

use super::*;
use crate::{
    protected_chat::{
        AndroidChatKeyRecords, ProfileEncryption, ProtectedChatAvailability,
        history::{ProtectedChatSendError, ProtectedComposerState, ProtectedMessageState},
    },
    secret_store::SecretStoreError,
};
use workspace_core::{
    messenger::encryption::{GroupKey, store::device_id},
    storage::{HistoryScope, PreparedSendBody},
};

pub(super) const CHAT_KEY: &str = "00000000-0000-0000-0000-000000000033";
/// Текущий ключ после ротации. Старый остаётся действительным для истории.
pub(super) const ROTATED_CHAT_KEY: &str = "00000000-0000-0000-0000-000000000034";

/// Подменяет только Android Keystore. Формат записей остаётся общим Core.
#[derive(Default)]
struct TestRecords {
    records: Mutex<HashMap<String, Zeroizing<Vec<u8>>>>, // Тестовые непрозрачные записи.
    unavailable: AtomicBool, // Имитирует потерю доступа к системному хранилищу.
    missing: AtomicBool,     // Имитирует отсутствие локальной записи до следующей сверки.
}

impl AndroidChatKeyRecords for TestRecords {
    /// Читает тестовую запись или сообщает о недоступном системном хранилище.
    fn read(&self, key: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err(SecretStoreError::Unavailable);
        }
        if self.missing.load(Ordering::SeqCst) {
            return Ok(None);
        }
        Ok(self
            .records
            .lock()
            .unwrap()
            .get(&key)
            .map(|record| record.to_vec()))
    }

    /// Заменяет целую непрозрачную тестовую запись.
    fn write(&self, key: String, bytes: Vec<u8>) -> Result<(), SecretStoreError> {
        if self.unavailable.load(Ordering::SeqCst) {
            return Err(SecretStoreError::Unavailable);
        }
        self.records
            .lock()
            .unwrap()
            .insert(key, Zeroizing::new(bytes));
        Ok(())
    }
}

use zeroize::Zeroizing;

/// Ставит защищённый конверт в очередь, читает подтверждённое тело и отзывает его при смене показа.
#[tokio::test]
async fn protected_history_and_queue_are_bound_to_device_and_current_presentation() {
    let remote = Arc::new(FixtureReviewState {
        protected: true,
        ..Default::default()
    });
    let (origin, server, _) =
        serve_sections_with_state(FixtureDelays::default(), remote.clone()).await;
    let directory = tempfile::tempdir().unwrap();
    let records = Arc::<TestRecords>::default();
    let protection = ProfileEncryption::new(directory.path(), records.clone()).unwrap();
    assert_eq!(device_id(directory.path()).unwrap(), protection.device);
    let engine = protection.engine.clone();
    let profile = open_fixture_with_protection(
        directory.path(),
        Arc::new(TestSecrets::default()),
        ProfileProtection::Ready(protection),
    );
    profile.restore().await.unwrap();
    let a = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let b = sign_in(&profile, &origin, "bob", None).await;
    for session in [&a, &b] {
        let catalog = profile
            .subscribe_to_chat_catalog(session.owner.clone(), session.generation)
            .unwrap();
        timeout(Duration::from_secs(5), async {
            loop {
                let snapshot = catalog.next().await.unwrap();
                if snapshot.status == ChatCatalogStatus::Ready {
                    assert!(
                        snapshot
                            .rows
                            .unwrap()
                            .iter()
                            .any(|row| row.id == CHAT && row.encrypted)
                    );
                    break;
                }
            }
        })
        .await
        .unwrap();
    }
    let stream = CHAT.parse().unwrap();
    let key_id = CHAT_KEY.parse().unwrap();
    let first = profile
        .activate_protected_chat(a.owner.clone(), a.generation)
        .unwrap();
    engine
        .save_key(
            &first.activation,
            stream,
            key_id,
            &GroupKey::from_bytes([7; 32]),
        )
        .unwrap();
    let chat = first
        .open_protected_chat_conversation(CHAT.into(), Some(TOPIC.into()))
        .await
        .unwrap();
    assert!(matches!(
        chat.next().await.unwrap().unwrap().composer,
        ProtectedComposerState::Available
    ));
    let public_id = chat
        .send_text("Текст только для владельца".into())
        .await
        .unwrap();
    let services = profile.services().unwrap();
    let scope = HistoryScope {
        stream_id: stream,
        topic_id: Some(TOPIC.parse().unwrap()),
    };
    let queued = services
        .sync
        .outbox(
            &a.owner.clone().into(),
            SessionGeneration(a.generation),
            scope,
        )
        .unwrap();
    let saved = queued
        .iter()
        .find(|row| row.snapshot.public_id.to_string() == public_id)
        .unwrap();
    let PreparedSendBody::Encrypted { ciphertext, .. } = &saved.snapshot.body else {
        panic!("expected protected outbox")
    };
    assert!(!ciphertext.contains("Текст только для владельца"));
    *remote.protected_ciphertext.lock().unwrap() = Some(ciphertext.clone());

    let other = profile
        .activate_protected_chat(b.owner.clone(), b.generation)
        .unwrap();
    assert!(matches!(
        chat.next().await,
        Err(SectionReadError::StaleSession)
    ));
    let other_chat = other
        .open_protected_chat_conversation(CHAT.into(), Some(TOPIC.into()))
        .await
        .unwrap();
    let locked = other_chat.next().await.unwrap().unwrap();
    assert!(matches!(locked.composer, ProtectedComposerState::Locked));
    assert!(
        locked
            .rows
            .iter()
            .any(|row| matches!(row.state, ProtectedMessageState::Locked) && row.body.is_none())
    );

    let current = profile
        .activate_protected_chat(a.owner.clone(), a.generation)
        .unwrap();
    first.stop();
    other.stop();
    let current_chat = current
        .open_protected_chat_conversation(CHAT.into(), Some(TOPIC.into()))
        .await
        .unwrap();
    let visible = current_chat.next().await.unwrap().unwrap();
    assert!(
        visible.rows.iter().any(|row| row.id == CHAT_MESSAGE
            && row.body.as_deref() == Some("Текст только для владельца"))
    );
    assert!(matches!(
        visible.composer,
        ProtectedComposerState::Available
    ));
    let active = current.activation.session();
    remote.key_rotated.store(true, Ordering::SeqCst);
    current_chat
        .send_text("Предыдущее доступное поколение".into())
        .await
        .unwrap();
    let outbox_count = services
        .sync
        .outbox(&active.owner, active.generation, scope)
        .unwrap()
        .len();
    records.missing.store(true, Ordering::SeqCst);
    assert!(matches!(
        current_chat.send_text("Пока нужен новый ключ".into()).await,
        Err(ProtectedChatSendError::MissingCurrentKey)
    ));
    records.missing.store(false, Ordering::SeqCst);
    let locked = timeout(Duration::from_secs(5), async {
        loop {
            let snapshot = current_chat.next().await.unwrap().unwrap();
            if matches!(snapshot.composer, ProtectedComposerState::Locked) {
                break snapshot;
            }
        }
    })
    .await
    .unwrap();
    assert!(
        locked.rows.iter().any(|row| row.id == CHAT_MESSAGE
            && row.body.as_deref() == Some("Текст только для владельца"))
    );
    assert_eq!(
        services
            .sync
            .outbox(&active.owner, active.generation, scope)
            .unwrap()
            .len(),
        outbox_count
    );
    current_chat.request_current_key().await.unwrap();
    engine
        .remove_key(&current.activation, stream, key_id)
        .unwrap();
    assert!(matches!(
        current_chat.next().await,
        Err(SectionReadError::StaleSession)
    ));
    assert!(matches!(
        current_chat.send_text("Больше не разрешено".into()).await,
        Err(ProtectedChatSendError::StaleSession)
    ));
    assert!(matches!(
        current_chat.request_current_key().await,
        Err(crate::sections::SectionWriteError::StaleSession)
    ));
    let restored = profile
        .activate_protected_chat(active.owner.clone().into(), active.generation.0)
        .unwrap();
    records.unavailable.store(true, Ordering::SeqCst);
    let failed = restored
        .open_protected_chat_conversation(CHAT.into(), Some(TOPIC.into()))
        .await
        .unwrap();
    let view = failed.next().await.unwrap().unwrap();
    assert!(matches!(view.composer, ProtectedComposerState::Unavailable));
    assert!(view.rows.iter().any(|row| row.id == CHAT_MESSAGE
        && row.body.is_none()
        && matches!(row.state, ProtectedMessageState::Unavailable)));
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Повторное открытие сохраняет UUID устройства, а повреждённый идентификатор не заменяется.
#[test]
fn device_identity_is_stable_and_invalid_identity_is_not_silently_replaced() {
    let directory = tempfile::tempdir().unwrap();
    let records = Arc::<TestRecords>::default();
    let initial = ProfileEncryption::new(directory.path(), records.clone()).unwrap();
    assert_eq!(
        ProfileEncryption::new(directory.path(), records.clone())
            .unwrap()
            .device,
        initial.device
    );
    std::fs::write(directory.path().join("chat-device-id"), "not a uuid").unwrap();
    assert!(matches!(
        ProfileEncryption::new(directory.path(), records),
        Err(SessionError::Storage)
    ));
}

/// Повреждённая идентичность закрывает защиту отдельно от запуска обычного профиля.
#[tokio::test]
async fn damaged_device_identity_keeps_the_ordinary_profile_available() {
    let directory = tempfile::tempdir().unwrap();
    let marker = directory.path().join("chat-device-id");
    std::fs::write(&marker, "not a uuid").unwrap();
    let profile = open_protected_profile(
        directory.path().to_str().unwrap().into(),
        Arc::<TestSecrets>::default(),
        Arc::<TestRecords>::default(),
    )
    .await
    .unwrap();
    profile.restore().await.unwrap();
    assert!(matches!(
        profile.protected_chat_availability().unwrap(),
        ProtectedChatAvailability::IdentityUnavailable
    ));
    profile.shutdown().await.unwrap();
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "not a uuid");
}

/// Явный повтор после смены показа сверяет тот же сохранённый запрос без второго POST.
#[tokio::test]
async fn protected_key_request_reuses_confirmed_record_after_reopening_route() {
    let remote = Arc::new(FixtureReviewState {
        protected: true,
        ..Default::default()
    });
    let (origin, server, writes) =
        serve_sections_with_state(FixtureDelays::default(), remote).await;
    let directory = tempfile::tempdir().unwrap();
    let records = Arc::<TestRecords>::default();
    let protection = ProfileEncryption::new(directory.path(), records.clone()).unwrap();
    let profile = open_fixture_with_protection(
        directory.path(),
        Arc::new(TestSecrets::default()),
        ProfileProtection::Ready(protection),
    );
    profile.restore().await.unwrap();
    let a = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let catalog = profile
        .subscribe_to_chat_catalog(a.owner.clone(), a.generation)
        .unwrap();
    timeout(Duration::from_secs(5), async {
        while catalog.next().await.unwrap().status != ChatCatalogStatus::Ready {}
    })
    .await
    .unwrap();
    for _ in 0..2 {
        let selected = profile
            .activate_protected_chat(a.owner.clone(), a.generation)
            .unwrap();
        let chat = selected
            .open_protected_chat_conversation(CHAT.into(), Some(TOPIC.into()))
            .await
            .unwrap();
        assert!(matches!(
            chat.next().await.unwrap().unwrap().composer,
            ProtectedComposerState::Locked
        ));
        chat.request_current_key().await.unwrap();
        chat.stop();
        selected.stop();
    }
    assert!(!records.records.lock().unwrap().is_empty());
    assert_eq!(
        writes.lock().unwrap().as_slice(),
        [("POST".into(), A.into())]
    );
    profile.shutdown().await.unwrap();
    server.abort();
}

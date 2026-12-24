//! Проверяет FCM-регистрацию на локальном HTTPS с синтетическим адресом.

use super::*;
use crate::{AndroidPushDelivery, AndroidPushError, AndroidPushRegistration};

const APP: &str = "com.exordos.workspace.android";
const INSTALLATION: &str = "00000000-0000-0000-0000-000000000075";
const DEVICES: &str = "/api/workspace/v1/push_devices/";

/// Переход переживает восстановление Auth, пока существует тот же сохранённый вход.
#[tokio::test]
async fn notification_tap_survives_cold_restore_but_not_same_owner_relogin() {
    let (origin, server, _) = serve_sections().await;
    let directory = tempfile::tempdir().unwrap();
    let secrets = Arc::<TestSecrets>::default();
    let profile = open_fixture(directory.path(), secrets.clone());
    profile.restore().await.unwrap();
    let initial = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let login = profile
        .capture_android_notification_login(initial.owner.clone(), initial.generation)
        .unwrap();
    let organization = origin.trim_start_matches("https://").replace(':', "-");
    let address =
        format!("ew://open/org/{organization}/project/{PROJECT}/stream/{CHAT}/topic/{TOPIC}");
    profile.shutdown().await.unwrap();
    drop(profile);

    let profile = open_fixture(directory.path(), secrets);
    profile.restore().await.unwrap();
    let active = profile
        .subscribe_to_sessions()
        .unwrap()
        .next()
        .await
        .unwrap()
        .pop()
        .unwrap();
    assert_eq!(active.owner, initial.owner);
    assert_ne!(active.generation, initial.generation);
    assert_eq!(
        profile
            .capture_android_notification_login(active.owner.clone(), active.generation)
            .unwrap(),
        login
    );
    assert!(matches!(
        profile
            .resolve_android_notification_topic(
                active.owner.clone(),
                initial.generation,
                login.clone(),
                address.clone()
            )
            .await,
        Err(SectionReadError::StaleSession)
    ));
    let target = profile
        .resolve_android_notification_topic(
            active.owner.clone(),
            active.generation,
            login.clone(),
            address.clone(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(target.topic_id, TOPIC);
    let wrong = address.replace(&format!("/stream/{CHAT}"), &format!("/stream/{ALT_CHAT}"));
    assert!(!matches!(
        profile
            .resolve_android_notification_topic(
                active.owner.clone(),
                active.generation,
                login.clone(),
                wrong
            )
            .await,
        Ok(Some(_))
    ));

    let replacement = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    assert_eq!(replacement.owner, initial.owner);
    assert_ne!(
        profile
            .capture_android_notification_login(replacement.owner.clone(), replacement.generation)
            .unwrap(),
        login
    );
    assert!(
        profile
            .resolve_android_notification_topic(
                replacement.owner,
                replacement.generation,
                login,
                address
            )
            .await
            .unwrap()
            .is_none()
    );
    profile.shutdown().await.unwrap();
    server.abort();
}

/// Сохраняет подтверждения локального транспорта и управляет временным сбоем удаления.
#[derive(Default)]
pub(super) struct Fixture {
    unavailable: AtomicBool, // DELETE ещё не подтверждён сервером.
    requests: Mutex<Vec<(String, String, String)>>, // Метод, UUID устройства и владелец.
}

impl Fixture {
    /// Распознаёт три серверные операции конкретного теста. Настоящий FCM здесь отсутствует.
    pub(super) fn respond(
        &self,
        method: &str,
        path: &str,
        user: &str,
        body: &Value,
    ) -> Option<(&'static str, Value)> {
        if path == "/api/workspace/v1/messenger/server_settings/" {
            assert_eq!(method, "GET");
            assert!(user.is_empty());
            return Some((
                "200 OK",
                json!({
                    "push_notifications_enabled":true, "organization_uuid":INSTALLATION
                }),
            ));
        }
        if path == "/api/workspace/v1/messenger/me/" {
            assert!(matches!(user, A | B));
            assert_eq!(method, "GET");
            return Some(("200 OK", json!({"uuid":user})));
        }
        let id = path.strip_prefix(DEVICES)?;
        assert!(matches!(user, A | B));
        self.requests
            .lock()
            .unwrap()
            .push((method.into(), id.into(), user.into()));
        Some(match method {
            "PUT" => {
                assert_eq!(body["transport"], "fcm");
                assert_eq!(body["platform"], "android");
                assert_eq!(body["encryption"]["kind"], "HPKE");
                assert_eq!(
                    body["encryption"]["algorithm"],
                    "HPKE-v1-BASE-X25519-HKDF-SHA256-AES-256-GCM"
                );
                assert!(
                    body["encryption"]["key_uuid"]
                        .as_str()
                        .unwrap()
                        .parse::<uuid::Uuid>()
                        .is_ok()
                );
                assert_eq!(body["encryption"]["public_key"].as_str().unwrap().len(), 43);
                assert!(matches!(
                    body["registration_token"].as_str(),
                    Some("fixture:FCM-1" | "fixture:FCM-2")
                ));
                (
                    "201 Created",
                    json!({"uuid":id, "user_uuid":user, "project_id":PROJECT}),
                )
            }
            "DELETE" if self.unavailable.load(Ordering::SeqCst) => {
                ("503 Service Unavailable", Value::Null)
            }
            "DELETE" => ("204 No Content", Value::Null),
            _ => panic!("неподдерживаемая тестовая операция"),
        })
    }
}

/// Ротация адреса сохраняет UUID, удаление одного аккаунта оставляет другой, а сбой повторяется.
#[tokio::test]
async fn fcm_reuses_registration_and_retries_only_the_originating_owner() {
    let remote = Arc::new(FixtureReviewState {
        push: Some(Fixture::default()),
        ..Default::default()
    });
    let (origin, server, _) =
        serve_sections_with_state(FixtureDelays::default(), remote.clone()).await;
    let profile_dir = tempfile::tempdir().unwrap();
    let profile = open_fixture(profile_dir.path(), Arc::<TestSecrets>::default());
    let records = Arc::<TestSecrets>::default();
    let ca = CertificateDer::from_pem_slice(CA).unwrap();
    let push =
        PushRegistration::with_private_ca(Arc::new(AndroidSecrets(records.clone())), ca.as_ref())
            .unwrap();
    profile
        .services()
        .unwrap()
        .push
        .set(Arc::new(push))
        .ok()
        .unwrap();
    profile.restore().await.unwrap();
    let a = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let b = sign_in(&profile, &origin, "bob", None).await;
    let register = |session: &SessionSnapshot, token: &str| {
        let (owner, generation, token) =
            (session.owner.clone(), session.generation, token.to_owned());
        let profile = profile.clone();
        async move {
            let result = profile
                .reconcile_android_push(
                    owner,
                    generation,
                    APP.into(),
                    AndroidPushDelivery::Allowed { token },
                )
                .await
                .unwrap();
            let AndroidPushRegistration::Registered { device_id } = result else {
                panic!("нет регистрации")
            };
            device_id
        }
    };
    assert!(matches!(
        profile
            .reconcile_android_push(
                a.owner.clone(),
                a.generation,
                APP.into(),
                AndroidPushDelivery::ProviderUnavailable
            )
            .await,
        Ok(AndroidPushRegistration::ProviderUnavailable)
    ));
    let first = register(&a, "fixture:FCM-1").await;
    assert_eq!(register(&a, "fixture:FCM-2").await, first);
    let other = register(&b, "fixture:FCM-1").await;
    assert_ne!(other, first);
    assert!(
        records
            .0
            .lock()
            .unwrap()
            .values()
            .all(|value| !value.contains("fixture:FCM"))
    );
    let server_push = remote.push.as_ref().unwrap();
    server_push.unavailable.store(true, Ordering::SeqCst);
    profile.logout(a.owner.clone(), a.generation).await.unwrap();
    assert!(matches!(
        profile
            .reconcile_android_push(
                a.owner,
                a.generation,
                APP.into(),
                AndroidPushDelivery::ProviderUnavailable
            )
            .await,
        Err(AndroidPushError::StaleSession)
    ));
    server_push.unavailable.store(false, Ordering::SeqCst);
    assert_eq!(register(&b, "fixture:FCM-2").await, other);
    let restored = sign_in(&profile, &origin, "alice", Some("123456".into())).await;
    let before = server_push.requests.lock().unwrap().len();
    assert!(matches!(
        profile
            .reconcile_android_push(
                restored.owner.clone(),
                restored.generation,
                "com.exordos.workspace".into(),
                AndroidPushDelivery::ProviderUnavailable
            )
            .await,
        Err(AndroidPushError::InvalidInput)
    ));
    assert_eq!(server_push.requests.lock().unwrap().len(), before);
    assert!(matches!(
        profile
            .reconcile_android_push(
                restored.owner.clone(),
                restored.generation,
                APP.into(),
                AndroidPushDelivery::ProviderUnavailable
            )
            .await,
        Ok(AndroidPushRegistration::ProviderUnavailable)
    ));
    assert_eq!(
        server_push.requests.lock().unwrap()[before..],
        [("DELETE".into(), first.clone(), A.into())]
    );
    assert_ne!(register(&restored, "fixture:FCM-2").await, first);
    let requests = server_push.requests.lock().unwrap();
    let deletes: Vec<_> = requests
        .iter()
        .filter(|(method, _, _)| method == "DELETE")
        .collect();
    assert_eq!(
        deletes,
        [
            &("DELETE".into(), first.clone(), A.into()),
            &("DELETE".into(), first, A.into())
        ]
    );
    drop(requests);
    profile.shutdown().await.unwrap();
    server.abort();
}

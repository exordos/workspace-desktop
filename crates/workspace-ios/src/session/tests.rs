//! Проверяет порядок снимков и закрытие мобильной подписки через настоящий Auth.

use std::{
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
    task::{Context, Wake},
    time::Duration,
};

use workspace_core::auth::{
    Clock, IamClient, IamError, IamProject, IamToken, SecretStore, StoreError,
};

use crate::{MobileAuth, login_storage::LoginStorage};

use super::*;

/// Возвращает данные двух тестовых аккаунтов без сетевых запросов.
#[derive(Default)]
pub(crate) struct TestIam {
    server: Option<String>,        // HTTPS стенд для тестов REST, если задан.
    project: Option<&'static str>, // UUID проекта для фикстур полного каталога.
    replacement_project: Option<&'static str>, // Второй проект для проверки замены входа.
    refreshes: AtomicUsize,        // Число продлений сохранённой сессии.
}

impl IamClient for TestIam {
    /// Возвращает фиксированный адрес тестового Workspace.
    fn normalize_server(&self, _: &str) -> Result<String, IamError> {
        Ok(self
            .server
            .clone()
            .unwrap_or_else(|| "https://demo.example".into()))
    }

    /// Выдаёт фиктивный токен пользователя до выбора проекта.
    fn login(&self, _: &str, user: &str, _: &str, _: Option<&str>) -> Result<IamToken, IamError> {
        Ok(token(user, None))
    }

    /// Возвращает доступный обоим аккаунтам проект.
    fn projects(&self, _: &str, _: &str) -> Result<Vec<IamProject>, IamError> {
        Ok(std::iter::once(self.project.unwrap_or("project"))
            .chain(self.replacement_project)
            .map(|id| IamProject {
                id: id.into(),
                name: "Project".into(),
                organization_id: None,
            })
            .collect())
    }

    /// Возвращает токен выбранного проекта для исходного пользователя.
    fn select_project(&self, _: &str, user: &str, project: &str) -> Result<IamToken, IamError> {
        let mut selected = token(user, Some(project));
        if self.replacement_project.is_some() {
            selected.access_token = format!("access-{user}-{project}");
            selected.refresh_token = Some(format!("{user}:{project}"));
        }
        Ok(selected)
    }

    /// Возвращает токен сохранённого проекта и учитывает вызов.
    fn refresh(&self, _: &str, user: &str) -> Result<IamToken, IamError> {
        self.refreshes.fetch_add(1, Ordering::SeqCst);
        if self.replacement_project.is_some()
            && let Some((user, project)) = user.split_once(':')
        {
            let mut refreshed = token(user, Some(project));
            refreshed.access_token = format!("refreshed-access-{user}-{project}");
            refreshed.refresh_token = Some(format!("{user}:{project}"));
            return Ok(refreshed);
        }
        Ok(token(user, Some(self.project.unwrap_or("project"))))
    }
}

/// Создаёт фиктивный токен для тестового IAM.
fn token(user: &str, project: Option<&str>) -> IamToken {
    IamToken {
        access_token: format!("access-{user}"),
        refresh_token: Some(user.into()),
        expires_in: Duration::from_secs(3600),
        user_id: user.into(),
        project_id: project.map(str::to_owned),
        organization_id: None,
    }
}

/// Создаёт Auth с изолированным хранилищем в памяти.
pub(crate) fn auth() -> Auth {
    auth_for_server(None)
}

/// Создаёт Auth с фиктивным IAM и адресом локального HTTPS API.
pub(crate) fn auth_for_server(server: Option<String>) -> Auth {
    auth_for_project(server, None)
}

/// Создаёт Auth с заданным UUID проекта для проверки настоящего каталога.
pub(crate) fn auth_for_project(server: Option<String>, project: Option<&'static str>) -> Auth {
    auth_for_project_with_storage(server, project, Arc::new(LoginStorage::default()))
}

/// Подключает фиктивный IAM к сохранённым данным повторно открытого тестового профиля.
pub(crate) fn auth_for_project_with_storage(
    server: Option<String>,
    project: Option<&'static str>,
    storage: Arc<LoginStorage>,
) -> Auth {
    let iam = TestIam {
        server,
        project,
        ..TestIam::default()
    };
    Auth::new(Arc::new(iam), storage.clone(), storage)
}

/// Даёт одному пользователю два проекта и выдаёт разные bearer-токены для проверки смены.
pub(crate) fn auth_for_project_replacement(
    server: String,
    project: &'static str,
    replacement_project: &'static str,
) -> Auth {
    auth_for_project_replacement_with_storage(
        server,
        project,
        replacement_project,
        Arc::new(LoginStorage::default()),
        None,
    )
}

/// Подключает тот же профиль и управляемые часы к фиктивному IAM смены проекта.
pub(crate) fn auth_for_project_replacement_with_storage(
    server: String,
    project: &'static str,
    replacement_project: &'static str,
    storage: Arc<LoginStorage>,
    clock: Option<Arc<dyn Clock>>,
) -> Auth {
    let iam = Arc::new(TestIam {
        server: Some(server),
        project: Some(project),
        replacement_project: Some(replacement_project),
        ..TestIam::default()
    });
    if let Some(clock) = clock {
        Auth::with_clock(iam, storage.clone(), storage, clock)
    } else {
        Auth::new(iam, storage.clone(), storage)
    }
}

/// Проводит вход через обе команды, которые вызываются мобильной оболочкой.
pub(crate) fn sign_in(auth: &Auth, user: &str) -> workspace_core::context::OwnerContext {
    let attempt = auth
        .begin_login("demo.example", user, "password", None)
        .unwrap();
    auth.complete_login(attempt.id, "project").unwrap()
}

/// Читает уже опубликованный снимок без ожидания, чтобы сбой не повесил тест.
fn ready_snapshot(subscription: &SessionSubscription) -> Vec<SessionSnapshot> {
    let mut next = std::pin::pin!(subscription.next());
    match next.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(Some(snapshot)) => snapshot,
        _ => panic!("ядро уже опубликовало снимок"),
    }
}

/// Считает пробуждения читающей задачи от ядра или close.
#[derive(Default)]
struct WakeCounter(AtomicUsize); // Число пробуждений, полученных задачей.

impl Wake for WakeCounter {
    /// Отмечает вызов без фоновой задачи или задержки.
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

/// Подписка сначала получает пустой список, затем актуальные состояния после входа и выхода.
#[test]
fn sends_initial_and_updated_snapshots_in_account_order() {
    let auth = auth();
    let subscription = SessionSubscription::subscribe(&auth);
    assert!(ready_snapshot(&subscription).is_empty());

    let counter = Arc::new(WakeCounter::default());
    let waker = Waker::from(counter.clone());
    let mut context = Context::from_waker(&waker);
    let mut next = std::pin::pin!(subscription.next());
    assert!(next.as_mut().poll(&mut context).is_pending());

    let bob = sign_in(&auth, "bob");
    assert!(counter.0.load(Ordering::SeqCst) > 0);
    let Poll::Ready(Some(first)) = next.as_mut().poll(&mut context) else {
        panic!("завершение входа должно разбудить подписку и отдать снимок")
    };
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].owner, bob.clone().into());
    assert_eq!(first[0].status, SessionStatus::Active);
    assert_eq!(first[0].generation, auth.snapshot()[0].generation.0);

    let alice = sign_in(&auth, "alice");
    let both = ready_snapshot(&subscription);
    assert_eq!(both.len(), 2);
    assert!(both[0].owner.account_id < both[1].owner.account_id);
    assert!(
        both.iter()
            .all(|session| session.status == SessionStatus::Active)
    );

    auth.logout(&bob.account_id).unwrap();
    let remaining = ready_snapshot(&subscription);
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].owner, alice.into());
    subscription.close();
}

/// Закрытие освобождает приёмник и будит чтение, даже когда в ядре ничего не меняется.
#[test]
fn closes_pending_read_and_ignores_later_updates() {
    let auth = auth();
    let subscription = SessionSubscription::subscribe(&auth);
    assert!(ready_snapshot(&subscription).is_empty());

    let counter = Arc::new(WakeCounter::default());
    let waker = Waker::from(counter.clone());
    let mut context = Context::from_waker(&waker);
    let mut next = std::pin::pin!(subscription.next());
    assert!(next.as_mut().poll(&mut context).is_pending());
    subscription.close();
    subscription.close();
    let wakes_after_close = counter.0.load(Ordering::SeqCst);
    assert!(wakes_after_close > 0);
    assert_eq!(next.as_mut().poll(&mut context), Poll::Ready(None));

    sign_in(&auth, "alice");
    assert_eq!(counter.0.load(Ordering::SeqCst), wakes_after_close);
    assert_eq!(futures::executor::block_on(subscription.next()), None);
}

/// Хранилище секретов с управляемым сбоем при удалении.
#[derive(Default)]
struct TestSecrets {
    records: LoginStorage, // Секреты тестового профиля, сохраняемые между экземплярами Auth.
    fail_removal: AtomicBool, // Первый вызов удаления вернёт ошибку, если установлен флаг.
}

impl SecretStore for TestSecrets {
    /// Читает секрет из общего тестового профиля.
    fn load(&self, key: &str) -> Result<Option<String>, StoreError> {
        SecretStore::load(&self.records, key)
    }

    /// Сохраняет секрет в общем тестовом профиле.
    fn save(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.records.save(key, value)
    }

    /// Имитирует временную ошибку Keychain и даёт повторить удаление.
    fn remove(&self, key: &str) -> Result<(), StoreError> {
        if self.fail_removal.swap(false, Ordering::SeqCst) {
            return Err(StoreError);
        }
        self.records.remove(key)
    }
}

/// Проверяет, что восстановление, вход и повтор выхода работают с тем же мобильным профилем.
#[test]
fn restores_and_retries_logout_using_the_current_snapshot() {
    let accounts = Arc::new(LoginStorage::default());
    let secrets = Arc::new(TestSecrets::default());
    let iam = Arc::new(TestIam::default());
    let open = || MobileAuth::with_auth(Auth::new(iam.clone(), accounts.clone(), secrets.clone()));
    let login = open();
    futures::executor::block_on(async {
        let attempt = login
            .begin_login(
                "demo.example".into(),
                "alice".into(),
                "password".into(),
                None,
            )
            .await
            .unwrap();
        let subscription = login.subscribe_to_sessions().unwrap();
        assert!(ready_snapshot(&subscription).is_empty());
        let committed = login
            .complete_login_with_generation(attempt.attempt_id, "project".into())
            .await
            .unwrap();
        let expected = std::slice::from_ref(&committed);
        assert_eq!(ready_snapshot(&subscription), expected);
        assert_eq!(login.session_snapshot().unwrap(), expected);
        let owner = committed.owner;
        login.close();

        let restored = open();
        let subscription = restored.subscribe_to_sessions().unwrap();
        assert!(ready_snapshot(&subscription).is_empty());
        restored.restore().await.unwrap();
        restored.restore().await.unwrap();
        let active = ready_snapshot(&subscription).pop().unwrap();
        assert_eq!(active.owner, owner);
        assert_eq!(active.status, SessionStatus::Active);
        assert_eq!(iam.refreshes.load(Ordering::SeqCst), 1);

        secrets.fail_removal.store(true, Ordering::SeqCst);
        assert_eq!(
            restored.logout(owner.clone(), active.generation).await,
            Err(SessionError::LogoutPending)
        );
        let pending = ready_snapshot(&subscription).pop().unwrap();
        assert_eq!(pending.owner, owner);
        assert_eq!(pending.status, SessionStatus::SigningOut);
        assert_ne!(pending.generation, active.generation);
        assert_eq!(
            restored.logout(owner.clone(), active.generation).await,
            Err(SessionError::SessionUnavailable)
        );
        restored.logout(owner, pending.generation).await.unwrap();
        assert!(ready_snapshot(&subscription).is_empty());

        restored.close();
        restored.close();
        assert_eq!(subscription.next().await, None);
        assert_eq!(restored.session_snapshot(), Err(SessionError::Closed));
        assert_eq!(restored.restore().await, Err(SessionError::Closed));
        let next_launch = open();
        next_launch.restore().await.unwrap();
        assert!(next_launch.session_snapshot().unwrap().is_empty());
        assert_eq!(iam.refreshes.load(Ordering::SeqCst), 1);
    });
}

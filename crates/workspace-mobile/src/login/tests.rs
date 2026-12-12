//! Проверяет типы мобильного входа и обработку попытки через Auth с управляемым IAM.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use workspace_core::{
    auth::{Clock, IamClient, IamProject, IamToken, SessionStatus},
    iam_http::WorkspaceIamHttp,
};

use crate::login_storage::LoginStorage;

use super::*;

const SERVER: &str = "https://demo.example";
const TIMEOUT: Duration = Duration::from_secs(5);

/// Останавливает выбор проекта, пока тест не разрешит ответ IAM.
struct SelectionGate {
    entered: mpsc::Sender<()>,   // Сообщает тесту, что Auth уже начал запрос.
    release: mpsc::Receiver<()>, // Ждёт разрешения вернуть ответ.
}

/// Управляет сценариями входа без сетевых запросов.
#[derive(Default)]
struct TestIam {
    fail_selection: AtomicBool, // Первый выбор вернёт временную ошибку, если установлен флаг.
    gate: Mutex<Option<SelectionGate>>, // Если задана, следующая попытка выбора дождётся теста.
}

impl IamClient for TestIam {
    /// Применяет реальное правило проверки адреса, не отправляя запрос.
    fn normalize_server(&self, server: &str) -> Result<String, IamError> {
        WorkspaceIamHttp::new().normalize_server(server)
    }

    /// Возвращает токен тестового пользователя или причину отказа.
    fn login(
        &self,
        server: &str,
        login: &str,
        password: &str,
        otp: Option<&str>,
    ) -> Result<IamToken, IamError> {
        assert_eq!(server, SERVER);
        if password != "test-password" {
            return Err(IamError::InvalidCredentials);
        }
        if login == "with-otp" && otp != Some("000000") {
            return Err(IamError::OtpRequired);
        }
        Ok(token(login, None))
    }

    /// Разделяет проекты пользователей по первому токену. Для empty возвращает пустой список.
    fn projects(&self, _: &str, access_token: &str) -> Result<Vec<IamProject>, IamError> {
        let user = access_token.strip_prefix("access-").unwrap();
        if user == "empty" {
            return Ok(Vec::new());
        }
        Ok(vec![IamProject {
            id: format!("project-{user}"),
            name: format!("Project {user}"),
            organization_id: (user != "bob").then(|| format!("org-{user}")),
        }])
    }

    /// Выдаёт токен проекта для владельца запроса после возможной паузы или сбоя.
    fn select_project(
        &self,
        _: &str,
        refresh_token: &str,
        project_id: &str,
    ) -> Result<IamToken, IamError> {
        let user = refresh_token.strip_prefix("refresh-").unwrap();
        assert_eq!(project_id, format!("project-{user}"));
        let gate = self.gate.lock().unwrap().take();
        if let Some(gate) = gate {
            gate.entered.send(()).unwrap();
            gate.release
                .recv_timeout(TIMEOUT)
                .expect("тест разрешил ответ IAM");
        }
        if self.fail_selection.swap(false, Ordering::SeqCst) {
            return Err(IamError::Temporary);
        }
        Ok(token(user, Some(project_id)))
    }

    /// Продление сессии не входит в сценарий первого входа.
    fn refresh(&self, _: &str, _: &str) -> Result<IamToken, IamError> {
        panic!("при первом входе Auth не должен продлевать сессию")
    }
}

/// Собирает фиктивные токены с согласованным владельцем.
fn token(user: &str, project: Option<&str>) -> IamToken {
    IamToken {
        access_token: format!("access-{user}"),
        refresh_token: Some(format!("refresh-{user}")),
        expires_in: Duration::from_secs(3600),
        user_id: user.into(),
        project_id: project.map(str::to_owned),
        organization_id: project
            .filter(|_| user != "bob")
            .map(|_| format!("org-{user}")),
    }
}

/// Создаёт изолированный Auth с управляемым IAM и временными хранилищами.
fn auth(iam: Arc<TestIam>) -> Auth {
    let storage = Arc::new(LoginStorage::default());
    Auth::new(iam, storage.clone(), storage)
}

/// Отправляет корректные тестовые данные от имени заданного пользователя.
fn begin(auth: &Auth, user: &str) -> LoginAttempt {
    begin_with_auth(auth, "demo.example", user, "test-password", None).unwrap()
}

/// Показывает запрос кода, неверный код и доступный проект при верном коде.
#[test]
fn distinguishes_otp_challenge_and_rejection() {
    let auth = auth(Arc::new(TestIam::default()));
    let login = |otp| begin_with_auth(&auth, SERVER, "with-otp", "test-password", otp);
    assert_eq!(login(None), Err(LoginError::OtpRequired));
    assert_eq!(login(Some("   ")), Err(LoginError::OtpRequired));
    assert_eq!(login(Some("123456")), Err(LoginError::InvalidOtp));
    let attempt = login(Some("000000")).unwrap();
    assert_eq!(
        attempt.projects,
        [LoginProject {
            id: "project-with-otp".into(),
            name: "Project with-otp".into(),
            organization_id: Some("org-with-otp".into()),
        }]
    );
    assert!(auth.snapshot().is_empty());
}

/// Проверяет, что ошибка адреса, неверный пароль и пустые проекты видны вызывающему коду.
#[test]
fn reports_invalid_inputs_and_cancels_the_empty_attempt() {
    let auth = auth(Arc::new(TestIam::default()));
    assert_eq!(
        begin_with_auth(&auth, "http://demo.example", "alice", "test-password", None),
        Err(LoginError::InvalidServer)
    );
    assert_eq!(
        begin_with_auth(&auth, SERVER, "alice", "wrong-password", None),
        Err(LoginError::InvalidCredentials)
    );
    assert_eq!(
        begin_with_auth(&auth, SERVER, "empty", "test-password", None),
        Err(LoginError::NoProjects)
    );
    let next = begin(&auth, "alice");
    assert_eq!(
        complete_with_auth(&auth, next.attempt_id - 1, "missing-project"),
        Err(LoginError::AttemptUnavailable)
    );
    assert!(auth.snapshot().is_empty());
}

/// Проверяет, что форма может повторить переходный сбой с тем же ID и завершить вход.
#[test]
fn retries_project_selection_and_publishes_saved_owner() {
    let iam = Arc::new(TestIam::default());
    iam.fail_selection.store(true, Ordering::SeqCst);
    let auth = auth(iam);
    let attempt = begin(&auth, "alice");
    let complete = || complete_with_auth(&auth, attempt.attempt_id, "project-alice");
    assert_eq!(complete(), Err(LoginError::TemporarilyUnavailable));
    assert!(auth.snapshot().is_empty());

    let owner = complete().unwrap();
    let sessions = auth.snapshot();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].status, SessionStatus::Active);
    assert_eq!(owner, sessions[0].context.clone().into());
    assert!(!owner.account_id.is_empty());
    assert_eq!(owner.server, SERVER);
    assert_eq!(owner.user_id, "alice");
    assert_eq!(owner.project_id, "project-alice");
    assert_eq!(owner.organization_id, "org-alice");
    assert_eq!(complete(), Err(LoginError::AttemptUnavailable));
}

/// Проверяет, что ID одной попытки не разрешает выбрать проект другой.
#[test]
fn keeps_projects_and_sessions_separate_by_owner() {
    let auth = auth(Arc::new(TestIam::default()));
    let alice = begin(&auth, "alice");
    let bob = begin(&auth, "bob");
    assert_eq!(bob.projects[0].organization_id, None);
    assert_eq!(
        complete_with_auth(&auth, alice.attempt_id, "project-bob"),
        Err(LoginError::UnknownProject)
    );
    assert!(auth.snapshot().is_empty());
    let owner_a = complete_with_auth(&auth, alice.attempt_id, "project-alice").unwrap();
    let owner_b = complete_with_auth(&auth, bob.attempt_id, "project-bob").unwrap();
    assert_ne!(owner_a.account_id, owner_b.account_id);
    assert_eq!(owner_b.user_id, "bob");
    assert_eq!(owner_b.organization_id, SERVER);
    assert_eq!(auth.snapshot().len(), 2);
}

/// Переводит часы вперёд без ожидания истечения попытки.
struct TestClock(Mutex<Instant>); // Текущий момент, который тест может заменить.

impl Clock for TestClock {
    /// Возвращает время, установленное тестом.
    fn now(&self) -> Instant {
        *self.0.lock().unwrap()
    }
}

/// Проверяет, что временный сбой не продлевает срок жизни попытки.
#[test]
fn rejects_retry_when_the_attempt_expires() {
    let iam = Arc::new(TestIam::default());
    iam.fail_selection.store(true, Ordering::SeqCst);
    let storage = Arc::new(LoginStorage::default());
    let clock = Arc::new(TestClock(Mutex::new(Instant::now())));
    let auth = Auth::with_clock(iam, storage.clone(), storage, clock.clone());
    let attempt = begin(&auth, "alice");
    let complete = || complete_with_auth(&auth, attempt.attempt_id, "project-alice");
    assert_eq!(complete(), Err(LoginError::TemporarilyUnavailable));
    *clock.0.lock().unwrap() += Duration::from_secs(301);
    assert_eq!(complete(), Err(LoginError::AttemptUnavailable));
    assert!(auth.snapshot().is_empty());
}

/// Отменяет выбор во время запроса и проверяет, что поздний ответ не сохраняет сессию.
#[test]
fn rejects_the_project_reply_after_cancellation() {
    let iam = Arc::new(TestIam::default());
    let (entered, wait) = mpsc::channel();
    let (resume, release) = mpsc::channel();
    *iam.gate.lock().unwrap() = Some(SelectionGate { entered, release });
    let auth = auth(iam);
    let attempt_id = begin(&auth, "alice").attempt_id;
    let task_auth = auth.clone();
    let task = thread::spawn(move || complete_with_auth(&task_auth, attempt_id, "project-alice"));
    wait.recv_timeout(TIMEOUT)
        .expect("Auth начал запрос проекта");
    auth.cancel_login(LoginAttemptId(attempt_id));
    auth.cancel_login(LoginAttemptId(attempt_id));
    resume.send(()).unwrap();

    assert_eq!(task.join().unwrap(), Err(LoginError::AttemptUnavailable));
    assert!(auth.snapshot().is_empty());
}

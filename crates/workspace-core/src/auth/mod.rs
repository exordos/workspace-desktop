//! Управляет входом, восстановлением сессий и выходом из аккаунта.
//! Контракты вынесены в contracts, продление токенов — в refresh. Здесь хранятся состояния и публикуются их изменения.

mod account_store;
mod contracts;
mod form;
mod refresh;

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use futures::channel::{mpsc as async_mpsc, oneshot};
use futures::future::join_all;
use futures::{Stream, StreamExt};
use uuid::Uuid;

use crate::context::{AccountId, OwnerContext, SessionGeneration};

pub use account_store::JsonAccountStore;
pub use contracts::*;
pub use form::LoginFormError;
use refresh::{RefreshFlight, TimedToken};

const LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

/// Сверяет явный ID организации. Адрес сервера в старой записи означает, что ID тогда не был известен.
fn owner_organization_matches(owner: &OwnerContext, organization_id: Option<&str>) -> bool {
    organization_id
        .is_none_or(|id| owner.organization_id == owner.server || id == owner.organization_id)
}

/// Источник времени, который в тестах можно заменить управляемыми часами.
pub trait Clock: Send + Sync + 'static {
    /// Возвращает текущий момент для проверки сроков действия.
    fn now(&self) -> Instant;
}

/// Часы приложения, которые используют монотонное время системы.
struct SystemClock;

impl Clock for SystemClock {
    /// Читает системное время для измерения интервалов.
    fn now(&self) -> Instant {
        Instant::now()
    }
}

/// Точка входа для работы с авторизацией. Копии используют общее состояние.
#[derive(Clone)]
pub struct Auth {
    inner: Arc<Inner>, // Общие зависимости и состояния сессий.
}

/// Доступ прежнего входа, который ещё можно применить при замене.
pub(crate) struct DisplacedSession {
    pub(crate) login: DisplacedPushLogin, // Маркер, который сохраняется вместе с новой сессией.
    pub(crate) generation: SessionGeneration, // Поколение, которое ещё можно обновить до замены.
    pub(crate) access: Option<zeroize::Zeroizing<String>>, // Действующий токен прежнего входа в памяти.
}

/// Разрешение на короткое чтение, которое не удерживает рабочий профиль при закрытии окна.
pub(crate) struct ActiveGeneration {
    inner: Weak<Inner>,            // Состояние Auth до освобождения рабочего профиля.
    owner: OwnerContext,           // Аккаунт, организация и проект подтверждённого доступа.
    generation: SessionGeneration, // Точное поколение входа.
}

impl ActiveGeneration {
    /// Выполняет чтение только если рабочий профиль и исходный вход ещё действуют.
    pub(crate) fn with_current<T>(&self, read: impl FnOnce() -> T) -> Option<T> {
        Auth {
            inner: self.inner.upgrade()?,
        }
        .with_active_generation(&self.owner, self.generation, read)
        .ok()
    }
}

/// Данные, которые используют все копии Auth.
struct Inner {
    iam: Arc<dyn IamClient>,         // Клиент запросов к серверу авторизации.
    accounts: Arc<dyn AccountStore>, // Хранилище записей аккаунтов.
    secrets: Arc<dyn SecretStore>,   // Защищённое хранилище токенов обновления.
    clock: Arc<dyn Clock>,           // Часы для сроков входа и действия токенов.
    sequence: AtomicU64,             // Общий счётчик попыток входа и поколений сессий.
    loaded: Mutex<bool>,             // Признак успешной загрузки сохранённых аккаунтов.
    slots: Mutex<HashMap<AccountId, Arc<Mutex<AccountState>>>>, // Состояния по аккаунтам. У каждого аккаунта своя блокировка.
    attempts: Mutex<HashMap<LoginAttemptId, PendingLogin>>, // Попытки, которые ещё ждут выбора проекта.
    publication: Mutex<Publication>, // Последние снимки сессий и подписчики на изменения.
}

/// Данные для завершения входа после выбора проекта.
struct PendingLogin {
    server: String,                   // Проверенный адрес сервера.
    user_id: String,                  // Идентификатор пользователя из ответа IAM.
    login: String,                    // Имя для входа, которое подтвердил IAM.
    refresh_token: String,            // Токен обновления для обмена на токен выбранного проекта.
    projects: Vec<IamProject>,        // Проекты, доступные этой попытке входа.
    recovery: Option<RecoveryTarget>, // Владелец и состояние отмены просроченного входа.
    expires_at: Instant,              // Момент, после которого выбор проекта отклоняется.
    selecting: bool,                  // Признак, что запрос выбора проекта уже выполняется.
    _expiration: mpsc::Sender<()>, // Канал закрывается при удалении попытки и останавливает ожидание таймера.
}

/// Привязывает попытку к одному просроченному входу и одной отправке формы.
#[derive(Clone)]
struct RecoveryTarget {
    owner: OwnerContext, // Сохранённые аккаунт и проект, которые восстанавливаем.
    generation: SessionGeneration, // Поколение, которое перезаписываем при успехе.
    control: SessionRecoveryControl, // Отмена и начало фиксации исходной попытки.
}

/// Состояния сессий, которые видны остальному приложению.
#[derive(Default)]
struct Publication {
    sessions: HashMap<AccountId, SessionSnapshot>, // Последний снимок по каждому сохранённому аккаунту.
    subscribers: Vec<async_mpsc::Sender<()>>, // Каналы, которые будят подписчиков при изменении снимков.
}

/// Текущее внутреннее состояние одного аккаунта.
struct AccountState {
    record: Option<AccountRecord>, // Сохранённые данные аккаунта. `None` означает, что записи нет.
    generation: SessionGeneration, // Номер входа, который защищает от результатов старых запросов.
    status: SessionStatus,         // Текущее состояние сессии.
    access: Option<TimedToken>,    // Токен доступа с датами обновления и истечения, если он есть.
    refresh_token: Option<String>, // Токен обновления в памяти, если его уже загрузили или получили.
    pending_token: Option<TimedToken>, // Ответ IAM, который ждёт успешного сохранения нового секрета.
    token_version: u64,                // Номер установленного токена доступа внутри текущей сессии.
    refresh: Option<RefreshFlight>,    // Текущая общая операция обновления, если она запущена.
    retry_at: Option<Instant>, // Ближайший момент повтора после временного сбоя, если он задан.
}

impl AccountState {
    /// Создаёт состояние для восстановления записи или для пустого аккаунта.
    fn new(record: Option<AccountRecord>) -> Self {
        let status = if record.as_ref().is_some_and(|record| !record.signed_out) {
            SessionStatus::Restoring
        } else {
            SessionStatus::SigningOut
        };
        Self {
            record,
            status,
            generation: SessionGeneration(0),
            access: None,
            refresh_token: None,
            pending_token: None,
            token_version: 0,
            refresh: None,
            retry_at: None,
        }
    }

    /// Меняет статус и сбрасывает токены и ожидающие обновления в памяти.
    fn end(&mut self, status: SessionStatus) {
        self.status = status;
        self.access = None;
        self.refresh_token = None;
        self.pending_token = None;
        self.refresh = None;
        self.retry_at = None;
    }
}

impl Auth {
    /// Создаёт авторизацию с системными часами и переданными хранилищами.
    pub fn new(
        iam: Arc<dyn IamClient>,
        accounts: Arc<dyn AccountStore>,
        secrets: Arc<dyn SecretStore>,
    ) -> Self {
        Self::with_clock(iam, accounts, secrets, Arc::new(SystemClock))
    }

    /// Создаёт авторизацию с заданными часами. В тестах ими можно управлять.
    pub fn with_clock(
        iam: Arc<dyn IamClient>,
        accounts: Arc<dyn AccountStore>,
        secrets: Arc<dyn SecretStore>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                iam,
                accounts,
                secrets,
                clock,
                sequence: AtomicU64::new(0),
                loaded: Mutex::new(false),
                slots: Mutex::new(HashMap::new()),
                attempts: Mutex::new(HashMap::new()),
                publication: Mutex::new(Publication::default()),
            }),
        }
    }

    /// Возвращает текущие состояния аккаунтов без токенов.
    pub fn snapshot(&self) -> Vec<SessionSnapshot> {
        self.inner.publication.lock().unwrap().snapshot()
    }

    /// Читает выбранный аккаунт профиля. Его текущий контекст и поколение берутся из снимка.
    pub fn preferred_account(&self) -> Result<Option<AccountId>, AuthError> {
        self.inner.accounts.preferred_account().map_err(Into::into)
    }

    /// Сохраняет аккаунт, только пока на экране подтверждённый контекст актуального входа.
    pub fn save_preferred_account(
        &self,
        context: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<(), AuthError> {
        self.with_active_generation(context, generation, || {
            self.inner
                .accounts
                .save_preferred_account(&context.account_id)
        })?
        .map_err(Into::into)
    }

    /// После выхода сохраняет запасной активный вход, если другого выбора уже нет.
    pub fn save_fallback_account(
        &self,
        context: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<AccountId, AuthError> {
        self.with_active_generation(context, generation, || {
            self.inner
                .accounts
                .save_fallback_account(&context.account_id)
        })?
        .map_err(Into::into)
    }

    /// Выполняет запись под той же блокировкой, что и отзыв сессии.
    /// Переданная функция не должна обращаться к авторизации или выполнять сетевые запросы.
    pub(crate) fn with_active_generation<T>(
        &self,
        context: &OwnerContext,
        generation: SessionGeneration,
        commit: impl FnOnce() -> T,
    ) -> Result<T, AuthError> {
        self.with_generation(
            context,
            generation,
            |state| state.status == SessionStatus::Active,
            |_| commit(),
        )
    }

    /// Даёт кадру отзываемую проверку поколения без владения рабочим профилем.
    pub(crate) fn active_generation(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> ActiveGeneration {
        ActiveGeneration {
            inner: Arc::downgrade(&self.inner),
            owner: owner.clone(),
            generation,
        }
    }

    /// Выполняет короткое чтение под блокировкой уже подтверждённого входа.
    /// Разрешает чтение при временном сбое. Внутри нельзя вызывать Auth, сеть или диск.
    pub fn with_confirmed_generation<T>(
        &self,
        context: &OwnerContext,
        generation: SessionGeneration,
        read: impl FnOnce() -> T,
    ) -> Result<T, AuthError> {
        self.with_generation(context, generation, Self::is_confirmed, |_| read())
    }

    /// Возвращает стабильный UUID уже подтверждённого входа для точного текущего поколения.
    pub fn confirmed_login_instance(
        &self,
        context: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<Uuid, AuthError> {
        self.with_generation(
            context,
            generation,
            Self::is_confirmed,
            Self::login_instance,
        )?
        .ok_or(StoreError.into())
    }

    /// Отличает проверенный вход от записи, которую ещё восстанавливает Auth.
    fn is_confirmed(state: &AccountState) -> bool {
        state.status == SessionStatus::Active
            || (state.status == SessionStatus::TemporarilyUnavailable && state.token_version != 0)
    }

    /// Проверяет владельца, поколение и допустимый статус под блокировкой аккаунта.
    fn with_generation<T>(
        &self,
        context: &OwnerContext,
        generation: SessionGeneration,
        allows: impl FnOnce(&AccountState) -> bool,
        action: impl FnOnce(&AccountRecord) -> T,
    ) -> Result<T, AuthError> {
        let slot = self.account_slot(&context.account_id)?;
        let state = slot.lock().unwrap();
        let record = state
            .record
            .as_ref()
            .filter(|record| {
                &record.context == context && state.generation == generation && allows(&state)
            })
            .ok_or(AuthError::SessionUnavailable)?;
        Ok(action(record))
    }

    /// Сразу отдаёт текущий список сессий, а после изменений — его свежую версию.
    pub fn subscribe(&self) -> impl Stream<Item = Vec<SessionSnapshot>> + use<> {
        let (mut sender, receiver) = async_mpsc::channel(1);
        let mut publication = self.inner.publication.lock().unwrap();
        let _ = sender.try_send(());
        publication.subscribers.push(sender);
        let inner = Arc::downgrade(&self.inner);
        receiver.filter_map(move |()| {
            let snapshot = inner
                .upgrade()
                .map(|inner| inner.publication.lock().unwrap().snapshot());
            std::future::ready(snapshot)
        })
    }

    /// Проверяет данные для входа и возвращает попытку со списком проектов.
    pub fn begin_login(
        &self,
        server: &str,
        login: &str,
        password: &str,
        otp: Option<&str>,
    ) -> Result<LoginAttempt, AuthError> {
        self.begin_login_for(server, login, password, otp, None)
    }

    /// Проверяет данные для восстановления именно этого просроченного входа и его проекта.
    pub fn begin_session_recovery(
        &self,
        owner: &OwnerContext,
        generation: SessionGeneration,
        login: &str,
        password: &str,
        otp: Option<&str>,
        control: SessionRecoveryControl,
    ) -> Result<LoginAttempt, AuthError> {
        self.begin_login_for(
            &owner.server,
            login,
            password,
            otp,
            Some(RecoveryTarget {
                owner: owner.clone(),
                generation,
                control,
            }),
        )
    }

    /// Выполняет общую проверку данных и готовит попытку с доступными проектами.
    fn begin_login_for(
        &self,
        server: &str,
        login: &str,
        password: &str,
        otp: Option<&str>,
        recovery: Option<RecoveryTarget>,
    ) -> Result<LoginAttempt, AuthError> {
        self.load_accounts()?;
        if let Some(recovery) = &recovery {
            let slot = self.account_slot(&recovery.owner.account_id)?;
            Self::check_recovery_target(
                &slot.lock().unwrap(),
                &recovery.owner,
                recovery.generation,
            )?;
        }
        let id = LoginAttemptId(self.next_sequence());
        let server = self.inner.iam.normalize_server(server)?;
        let token = self.inner.iam.login(&server, login, password, otp)?;
        if token.user_id.is_empty() || token.access_token.is_empty() {
            return Err(IamError::InvalidResponse.into());
        }
        if let Some(recovery) = &recovery
            && (token.user_id != recovery.owner.user_id || server != recovery.owner.server)
        {
            return Err(AuthError::RecoveryOwnerMismatch);
        }
        let refresh_token = token
            .refresh_token
            .filter(|token| !token.is_empty())
            .ok_or(IamError::InvalidResponse)?;
        let mut projects = self.inner.iam.projects(&server, &token.access_token)?;
        if let Some(recovery) = &recovery {
            projects.retain(|project| project.id == recovery.owner.project_id);
            if projects.is_empty() {
                return Err(AuthError::UnknownProject);
            }
        }
        let (expiration, expiration_signal) = mpsc::channel();
        self.inner.attempts.lock().unwrap().insert(
            id,
            PendingLogin {
                server,
                user_id: token.user_id,
                login: login.trim().into(),
                refresh_token,
                projects: projects.clone(),
                recovery,
                expires_at: self.inner.clock.now() + LOGIN_TIMEOUT,
                selecting: false,
                _expiration: expiration,
            },
        );
        let inner = Arc::downgrade(&self.inner);
        if thread::Builder::new()
            .name("login-expiration".into())
            .spawn(move || {
                if expiration_signal.recv_timeout(LOGIN_TIMEOUT)
                    == Err(mpsc::RecvTimeoutError::Timeout)
                    && let Some(inner) = inner.upgrade()
                {
                    inner.attempts.lock().unwrap().remove(&id);
                }
            })
            .is_err()
        {
            self.cancel_login(id);
            return Err(AuthError::WorkerUnavailable);
        }
        Ok(LoginAttempt { id, projects })
    }

    /// Отменяет выбор проекта и освобождает временные данные попытки.
    pub fn cancel_login(&self, attempt: LoginAttemptId) {
        self.inner.attempts.lock().unwrap().remove(&attempt);
    }

    /// Проверяет выбранный проект, получает токен и сохраняет новую сессию.
    /// При временном сбое IAM ту же попытку можно повторить до истечения срока.
    pub fn complete_login(
        &self,
        attempt: LoginAttemptId,
        project_id: &str,
    ) -> Result<OwnerContext, AuthError> {
        self.complete_login_with_generation(attempt, project_id)
            .map(|(owner, _)| owner)
    }

    /// Возвращает владельца и поколение, записанные одной операцией входа.
    pub fn complete_login_with_generation(
        &self,
        attempt: LoginAttemptId,
        project_id: &str,
    ) -> Result<(OwnerContext, SessionGeneration), AuthError> {
        self.complete_login_inner(attempt, project_id, None::<fn(&DisplacedSession)>)
            .map(|(owner, generation, _)| (owner, generation))
    }

    /// Завершает вход и возвращает прежнюю регистрацию только при явной замене.
    pub(crate) fn complete_login_inner(
        &self,
        attempt: LoginAttemptId,
        project_id: &str,
        before_displacement: Option<impl FnOnce(&DisplacedSession)>,
    ) -> Result<(OwnerContext, SessionGeneration, Option<DisplacedSession>), AuthError> {
        let (server, user_id, login_name, refresh_token, project, recovery) = {
            let mut attempts = self.inner.attempts.lock().unwrap();
            let login = self.current_login(&mut attempts, attempt)?;
            if login.selecting {
                return Err(AuthError::AttemptUnavailable);
            }
            let project = login
                .projects
                .iter()
                .find(|project| project.id == project_id)
                .cloned()
                .ok_or(AuthError::UnknownProject)?;
            login.selecting = true;
            (
                login.server.clone(),
                login.user_id.clone(),
                login.login.clone(),
                login.refresh_token.clone(),
                project,
                login.recovery.clone(),
            )
        };
        // Запрос выполняется без блокировки. После него ещё раз проверяем, жива ли попытка.
        let requested_at = self.inner.clock.now();
        let selection = self
            .inner
            .iam
            .select_project(&server, &refresh_token, project_id);
        let token = {
            let mut attempts = self.inner.attempts.lock().unwrap();
            let login = self.current_login(&mut attempts, attempt)?;
            match selection {
                Ok(token) => token,
                Err(error) => {
                    if error == IamError::Temporary {
                        login.selecting = false;
                    } else {
                        attempts.remove(&attempt);
                    }
                    return Err(error.into());
                }
            }
        };

        let result = (|| {
            if let (Some(expected), Some(actual)) =
                (&project.organization_id, &token.organization_id)
                && expected != actual
            {
                return Err(IamError::InvalidResponse.into());
            }
            let account_id = Self::account_id(&server, &user_id);
            let organization_id = project
                .organization_id
                .or_else(|| token.organization_id.clone());
            let organization_id = match &recovery {
                Some(recovery) => {
                    if !owner_organization_matches(&recovery.owner, organization_id.as_deref()) {
                        return Err(AuthError::UnknownProject);
                    }
                    // Данные профиля и кэша остаются в области сохранённого входа.
                    recovery.owner.organization_id.clone()
                }
                None => organization_id.unwrap_or_else(|| server.clone()),
            };
            let context = OwnerContext {
                account_id: account_id.clone(),
                organization_id,
                server,
                project_id: project_id.into(),
                user_id,
            };
            if let Some(recovery) = &recovery
                && context != recovery.owner
            {
                return Err(AuthError::UnknownProject);
            }
            let token = TimedToken::new(token, &context, requested_at)?;
            let slot = self.slot_or_insert(&account_id);
            let track_displacement = before_displacement.is_some() && recovery.is_none();
            if track_displacement && let Some(prepare) = before_displacement {
                let previous = {
                    let state = slot.lock().unwrap();
                    (state.generation.0 <= attempt.0)
                        .then(|| self.displacement(&state))
                        .flatten()
                };
                if let Some(previous) = previous
                    .as_ref()
                    .filter(|previous| previous.access.is_none())
                {
                    // Запрос не держит блокировку аккаунта. Перед записью проверим попытку и поколение.
                    prepare(previous);
                }
            }
            let mut state = slot.lock().unwrap();
            if let Some(recovery) = &recovery {
                Self::check_recovery_target(&state, &recovery.owner, recovery.generation)?;
            }
            // Запоздавший ответ не должен заменить состояние, которое уже изменилось.
            if state.generation.0 > attempt.0 {
                return Err(AuthError::AttemptUnavailable);
            }
            {
                // Пока запись не началась, отмена или истечение срока всё ещё могут её остановить.
                let mut attempts = self.inner.attempts.lock().unwrap();
                self.current_login(&mut attempts, attempt)?;
                if let Some(recovery) = &recovery {
                    recovery.control.claim_commit()?;
                }
                attempts.remove(&attempt);
            }
            // Восстановление продолжает тот же вход, поэтому его push UUID остаётся действующим.
            let push_login = if recovery.is_some() {
                state.record.as_ref().and_then(Self::login_instance)
            } else {
                None
            };
            let displaced = track_displacement
                .then(|| self.displacement(&state))
                .flatten();
            self.commit_login(
                &mut state,
                context.clone(),
                login_name,
                token,
                refresh_token,
                push_login,
                displaced.as_ref().map(|previous| previous.login.clone()),
            )?;
            Ok((context, state.generation, displaced))
        })();
        if result.is_err() {
            self.cancel_login(attempt);
        }
        result
    }

    /// Возвращает попытку, которую ещё можно завершить, и освобождает просроченную.
    fn current_login<'a>(
        &self,
        attempts: &'a mut HashMap<LoginAttemptId, PendingLogin>,
        attempt: LoginAttemptId,
    ) -> Result<&'a mut PendingLogin, AuthError> {
        if attempts
            .get(&attempt)
            .is_some_and(|login| login.expires_at <= self.inner.clock.now())
        {
            attempts.remove(&attempt);
        }
        attempts
            .get_mut(&attempt)
            .ok_or(AuthError::AttemptUnavailable)
    }

    /// Проверяет, что запись всё ещё ждёт повторного входа именно этого поколения.
    fn check_recovery_target(
        state: &AccountState,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<(), AuthError> {
        if state.generation != generation
            || state.status != SessionStatus::ReauthenticationRequired
            || state.record.as_ref().map(|record| &record.context) != Some(owner)
        {
            return Err(AuthError::AttemptUnavailable);
        }
        Ok(())
    }

    /// Считывает прежний вход до того, как явный вход запишет новый UUID.
    fn displacement(&self, state: &AccountState) -> Option<DisplacedSession> {
        let previous = state
            .record
            .as_ref()
            .filter(|previous| !previous.signed_out)?;
        Some(DisplacedSession {
            login: DisplacedPushLogin {
                owner: previous.context.clone(),
                login: Self::login_instance(previous)?,
            },
            generation: state.generation,
            // Это токен Workspace, который access_token_for_generation выдаёт для Messenger.
            access: state
                .valid_access(self.inner.clock.now())
                .map(zeroize::Zeroizing::new),
        })
    }

    /// Читает незавершённые отзывы, включая скрытые записи после выхода.
    pub(crate) fn displaced_push_logins(
        &self,
        account_id: Option<&AccountId>,
    ) -> Vec<DisplacedPushLogin> {
        let slots: Vec<_> = self
            .inner
            .slots
            .lock()
            .unwrap()
            .iter()
            .filter(|(id, _)| account_id.is_none_or(|account| *id == account))
            .map(|(_, slot)| slot.clone())
            .collect();
        slots
            .into_iter()
            .flat_map(|slot| {
                let state = slot.lock().unwrap();
                state
                    .record
                    .as_ref()
                    .map(|record| record.displaced_push_logins.clone())
                    .unwrap_or_default()
            })
            .collect()
    }

    /// Убирает маркер только после локальной очистки, сохраняя новые маркеры и другие поля аккаунта.
    pub(crate) fn confirm_push_displacement(
        &self,
        displaced: &DisplacedPushLogin,
    ) -> Result<(), AuthError> {
        let slot = self.account_slot(&displaced.owner.account_id)?;
        let mut state = slot.lock().unwrap();
        if let Some(record) = state.record.as_mut()
            && record.displaced_push_logins.contains(displaced)
        {
            let mut updated = record.clone();
            updated
                .displaced_push_logins
                .retain(|pending| pending != displaced);
            self.inner.accounts.save(&updated)?;
            *record = updated;
            if record.signed_out && record.displaced_push_logins.is_empty() {
                let result = self.finish_logout(&mut state, None);
                self.publish(&displaced.owner.account_id, &state);
                result?;
            }
        }
        Ok(())
    }

    /// Загружает сохранённые аккаунты и ждёт обновления сессий или очистки после выхода.
    pub async fn restore(&self) -> Result<(), AuthError> {
        self.load_accounts()?;
        let slots: Vec<_> = self.inner.slots.lock().unwrap().values().cloned().collect();
        let mut flights = Vec::new();
        let mut cleanups = Vec::new();
        for slot in slots {
            let mut state = slot.lock().unwrap();
            match state.status {
                SessionStatus::Restoring | SessionStatus::TemporarilyUnavailable => {
                    flights.push(self.refresh_flight(&slot, &mut state)?);
                }
                SessionStatus::SigningOut
                    if state
                        .record
                        .as_ref()
                        .is_some_and(|record| record.signed_out) =>
                {
                    let auth = self.clone();
                    let slot = slot.clone();
                    let generation = state.generation;
                    let (send, receive) = oneshot::channel();
                    thread::Builder::new()
                        .name("logout-cleanup".into())
                        .spawn(move || {
                            let mut state = slot.lock().unwrap();
                            let record = state.record.as_ref().filter(|record| record.signed_out);
                            if state.generation == generation
                                && let Some(record) = record
                            {
                                let account_id = record.context.account_id.clone();
                                if auth.finish_logout(&mut state, None).is_ok() {
                                    auth.publish(&account_id, &state);
                                }
                            }
                            let _ = send.send(());
                        })
                        .map_err(|_| AuthError::WorkerUnavailable)?;
                    cleanups.push(receive);
                }
                _ => {}
            }
        }
        futures::join!(join_all(flights), join_all(cleanups));
        Ok(())
    }

    /// Останавливает сессию аккаунта и удаляет сохранённые данные. При сбое очистку можно повторить.
    pub fn logout(&self, account_id: &AccountId) -> Result<(), AuthError> {
        self.load_accounts()?;
        let slot = self.slot_or_insert(account_id);
        let mut state = slot.lock().unwrap();
        self.logout_state(account_id, &mut state, None)
    }

    /// Завершает только поколение, из которого окно подтвердило выход.
    pub fn logout_generation(
        &self,
        context: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<(), AuthError> {
        self.logout_generation_with(context, generation, || Ok(()))
    }

    /// Отзывает данные модуля для точного входа. При сбое сохраняет отметку для повтора.
    pub(crate) fn logout_generation_with(
        &self,
        context: &OwnerContext,
        generation: SessionGeneration,
        cleanup: impl FnOnce() -> Result<(), StoreError>,
    ) -> Result<(), AuthError> {
        let slot = self.account_slot(&context.account_id)?;
        let mut state = slot.lock().unwrap();
        let record = state
            .record
            .as_ref()
            .filter(|record| &record.context == context && state.generation == generation)
            .ok_or(AuthError::SessionUnavailable)?;
        let pending = if cleanup().is_err() {
            Some(DisplacedPushLogin {
                owner: context.clone(),
                login: Self::login_instance(record).ok_or(StoreError)?,
            })
        } else {
            None
        };
        self.logout_state(&context.account_id, &mut state, pending)
    }

    /// Передаёт стабильный UUID записи входа. Продление и перезапуск не меняют его.
    pub(crate) fn with_login_instance<T>(
        &self,
        context: &OwnerContext,
        generation: SessionGeneration,
        apply: impl FnOnce(Uuid) -> T,
    ) -> Result<T, AuthError> {
        let slot = self.account_slot(&context.account_id)?;
        let state = slot.lock().unwrap();
        let record = state
            .record
            .as_ref()
            .filter(|record| {
                &record.context == context
                    && state.generation == generation
                    && !matches!(
                        state.status,
                        SessionStatus::SigningOut | SessionStatus::ReauthenticationRequired
                    )
            })
            .ok_or(AuthError::SessionUnavailable)?;
        let instance = Self::login_instance(record).ok_or(StoreError)?;
        Ok(apply(instance))
    }

    /// Читает стабильный UUID из имени записи входа в защищённом хранилище.
    fn login_instance(record: &AccountRecord) -> Option<Uuid> {
        record.push_login.or_else(|| {
            record
                .secret_key
                .split_once(':')
                .and_then(|(_, id)| Uuid::parse_str(id).ok())
        })
    }

    /// Публикует отзыв доступа до удаления секретов, пока заблокирован исходный вход.
    fn logout_state(
        &self,
        account_id: &AccountId,
        state: &mut AccountState,
        pending: Option<DisplacedPushLogin>,
    ) -> Result<(), AuthError> {
        state.end(SessionStatus::SigningOut);
        state.generation = SessionGeneration(self.next_sequence());
        self.publish(account_id, state);
        self.finish_logout(state, pending)?;
        self.publish(account_id, state);
        Ok(())
    }

    /// Вычисляет одинаковый идентификатор для одной пары сервер и пользователь.
    fn account_id(server: &str, user_id: &str) -> AccountId {
        let identity = format!("{server}\0{user_id}");
        AccountId(Uuid::new_v5(&Uuid::NAMESPACE_URL, identity.as_bytes()).to_string())
    }

    /// Проверяет, что ключ секрета принадлежит аккаунту и оканчивается корректным UUID.
    fn check_secret_key(account_id: &AccountId, key: &str) -> bool {
        key.split_once(':')
            .is_some_and(|(owner, nonce)| owner == account_id.0 && Uuid::parse_str(nonce).is_ok())
    }

    /// Выдаёт следующий номер для попытки входа или поколения сессии.
    fn next_sequence(&self) -> u64 {
        self.inner.sequence.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Находит состояние аккаунта или создаёт пустое.
    fn slot_or_insert(&self, account_id: &AccountId) -> Arc<Mutex<AccountState>> {
        self.inner
            .slots
            .lock()
            .unwrap()
            .entry(account_id.clone())
            .or_insert_with(|| Arc::new(Mutex::new(AccountState::new(None))))
            .clone()
    }

    /// Находит существующее состояние или сообщает, что сессия недоступна.
    fn account_slot(&self, account_id: &AccountId) -> Result<Arc<Mutex<AccountState>>, AuthError> {
        self.inner
            .slots
            .lock()
            .unwrap()
            .get(account_id)
            .cloned()
            .ok_or(AuthError::SessionUnavailable)
    }

    /// Один раз читает и проверяет записи аккаунтов, затем публикует их состояния.
    /// Окно может вызвать этот шаг до первого снимка. Сетевое восстановление выполняет `restore`.
    pub fn load_accounts(&self) -> Result<(), AuthError> {
        let mut loaded = self.inner.loaded.lock().unwrap();
        if !*loaded {
            let records = self.inner.accounts.load()?;
            if records.iter().any(|record| {
                let context = &record.context;
                context.account_id != Self::account_id(&context.server, &context.user_id)
                    || !Self::check_secret_key(&context.account_id, &record.secret_key)
                    || record.push_login.is_some_and(|login| login.is_nil())
                    || record.displaced_push_logins.iter().any(|entry| {
                        entry.owner.account_id != context.account_id
                            || entry.owner.server != context.server
                            || entry.owner.user_id != context.user_id
                            || entry.login.is_nil()
                    })
                    || record
                        .retired_secret_keys
                        .iter()
                        .any(|key| !Self::check_secret_key(&context.account_id, key))
            }) {
                return Err(StoreError.into());
            }
            let mut slots = self.inner.slots.lock().unwrap();
            for record in records {
                let account_id = record.context.account_id.clone();
                let mut state = AccountState::new(Some(record));
                state.generation = SessionGeneration(self.next_sequence());
                self.publish(&account_id, &state);
                slots.insert(account_id, Arc::new(Mutex::new(state)));
            }
            *loaded = true;
        }
        Ok(())
    }

    /// Сохраняет новый секрет и запись аккаунта, затем включает сессию и удаляет старые секреты.
    fn commit_login(
        &self,
        state: &mut AccountState,
        context: OwnerContext,
        login: String,
        token: TimedToken,
        base_refresh: String,
        push_login: Option<Uuid>,
        displaced: Option<DisplacedPushLogin>,
    ) -> Result<(), AuthError> {
        let mut record = AccountRecord {
            secret_key: format!("{}:{}", context.account_id.0, Uuid::new_v4()),
            context,
            login: (!login.is_empty()).then_some(login),
            push_login,
            signed_out: false,
            retired_secret_keys: Vec::new(),
            displaced_push_logins: Vec::new(),
        };
        if let Some(previous) = &state.record {
            record
                .displaced_push_logins
                .clone_from(&previous.displaced_push_logins);
            record
                .retired_secret_keys
                .clone_from(&previous.retired_secret_keys);
            record.retired_secret_keys.push(previous.secret_key.clone());
        }
        record.displaced_push_logins.extend(displaced);
        // Храним новый секрет под отдельным ключом, чтобы сохранить старый вход при сбое записи.
        let refresh_token = token.replacement_refresh().cloned().unwrap_or(base_refresh);
        self.inner
            .secrets
            .save(&record.secret_key, &refresh_token)?;
        if let Err(error) = self.inner.accounts.save(&record) {
            let _ = self.inner.secrets.remove(&record.secret_key);
            return Err(error.into());
        }
        let account_id = record.context.account_id.clone();
        *state = AccountState::new(Some(record));
        state.generation = SessionGeneration(self.next_sequence());
        state.refresh_token = Some(refresh_token);
        state.install(token);
        self.publish(&account_id, state);
        if let Some(record) = &mut state.record {
            let mut cleaned = record.clone();
            cleaned
                .retired_secret_keys
                .retain(|key| self.inner.secrets.remove(key).is_err());
            if cleaned.retired_secret_keys != record.retired_secret_keys
                && self.inner.accounts.save(&cleaned).is_ok()
            {
                *record = cleaned;
            }
        }
        Ok(())
    }

    /// Удаляет секреты и запись входа, сохраняя незавершённый локальный отзыв после выхода.
    fn finish_logout(
        &self,
        state: &mut AccountState,
        pending: Option<DisplacedPushLogin>,
    ) -> Result<(), AuthError> {
        let Some(record) = &mut state.record else {
            return Ok(());
        };
        let pending = pending.filter(|entry| !record.displaced_push_logins.contains(entry));
        // Записываем выход и незавершённый локальный отзыв до удаления токенов.
        if !record.signed_out || pending.is_some() {
            let mut signed_out = record.clone();
            signed_out.signed_out = true;
            signed_out.displaced_push_logins.extend(pending);
            self.inner
                .accounts
                .save(&signed_out)
                .map_err(|_| AuthError::LogoutPending)?;
            *record = signed_out;
        }
        for key in record
            .retired_secret_keys
            .iter()
            .chain([&record.secret_key])
        {
            self.inner
                .secrets
                .remove(key)
                .map_err(|_| AuthError::LogoutPending)?;
        }
        if !record.displaced_push_logins.is_empty() {
            return Ok(());
        }
        self.inner
            .accounts
            .remove(&record.context.account_id)
            .map_err(|_| AuthError::LogoutPending)?;
        state.record = None;
        Ok(())
    }

    /// Обновляет снимок аккаунта и уведомляет подписчиков об изменении.
    fn publish(&self, account_id: &AccountId, state: &AccountState) {
        let mut publication = self.inner.publication.lock().unwrap();
        if let Some(record) = state
            .record
            .as_ref()
            .filter(|record| !record.signed_out || record.displaced_push_logins.is_empty())
        {
            publication.sessions.insert(
                account_id.clone(),
                SessionSnapshot {
                    context: record.context.clone(),
                    login: record.login.clone(),
                    generation: state.generation,
                    status: state.status,
                    token_version: state.token_version,
                },
            );
        } else {
            publication.sessions.remove(account_id);
        }
        publication.subscribers.retain_mut(|subscriber| {
            let _ = subscriber.try_send(());
            !subscriber.is_closed()
        });
    }
}

impl Publication {
    /// Собирает копии снимков в стабильном порядке по идентификаторам аккаунтов.
    fn snapshot(&self) -> Vec<SessionSnapshot> {
        let mut snapshot: Vec<_> = self.sessions.values().cloned().collect();
        snapshot.sort_by(|left, right| left.context.account_id.cmp(&right.context.account_id));
        snapshot
    }
}

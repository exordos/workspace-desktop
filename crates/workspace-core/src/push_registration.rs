//! Сверяет мобильную доставку в контексте входа Workspace.
//! Хранит UUID регистрации, отзывает ключ превью при отключении и повторяет незавершённое снятие.

mod http;
mod journal;

use std::{
    collections::HashMap,
    sync::{
        Arc, Mutex, OnceLock, Weak,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use reqwest::Certificate;
use thiserror::Error;
use tokio::sync::Mutex as AsyncMutex;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{
    auth::{
        Auth, AuthError, DisplacedPushLogin, DisplacedSession, IamError, LoginAttemptId,
        SecretStore, Service, StoreError,
    },
    context::{AccountId, OwnerContext, SessionGeneration},
};

use self::{http::PushHttp, journal::Journal};

const REPLACEMENT_REFRESH_TIMEOUT: Duration = Duration::from_secs(1);
const REMOVAL_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_TOKEN_BYTES: usize = 2048; // Сервер принимает не более 4096 шестнадцатеричных символов.
const MAX_FCM_TOKEN_BYTES: usize = 4096;

/// Окружение APNs, указанное в профиле подписи приложения.
#[derive(Clone, Copy)]
pub enum ApnsEnvironment {
    Sandbox,    // Профиль для разработки.
    Production, // Профиль для распространения.
}

/// Байты адреса устройства; никогда не попадают в сообщения об ошибках.
pub struct ApnsToken(Zeroizing<Vec<u8>>); // Токен, который выдала ОС.

impl ApnsToken {
    /// Принимает адрес любой непустой длины в пределах контракта Workspace.
    pub fn from_bytes(bytes: Vec<u8>) -> Result<Self, PushRegistrationError> {
        let bytes = Zeroizing::new(bytes);
        if bytes.is_empty() || bytes.len() > MAX_TOKEN_BYTES {
            return Err(PushRegistrationError::InvalidInput);
        }
        Ok(Self(bytes))
    }

    /// Кодирует адрес в нижнем регистре для поля registration_token.
    fn hex(&self) -> Zeroizing<String> {
        use std::fmt::Write as _;
        let mut hex = Zeroizing::new(String::with_capacity(self.0.len() * 2));
        for byte in self.0.iter() {
            write!(*hex, "{byte:02x}").expect("запись в String");
        }
        hex
    }
}

/// Состояние доставки, которое оболочка получила от ОС.
pub enum ApnsDelivery {
    Denied, // Доставка запрещена на устройстве.
    Allowed {
        environment: ApnsEnvironment, // Окружение токена.
        token: ApnsToken,             // Адрес из APNs.
    },
}

/// Адрес FCM. Формат поставщика сохраняется, значение не выводится в диагностике.
pub struct FcmToken(Zeroizing<String>); // Непрозрачный токен установки.

impl FcmToken {
    /// Принимает непустой токен без пробельных и управляющих символов.
    pub fn from_string(token: String) -> Result<Self, PushRegistrationError> {
        let token = Zeroizing::new(token);
        if token.is_empty()
            || token.len() > MAX_FCM_TOKEN_BYTES
            || !token.bytes().all(|byte| byte.is_ascii_graphic())
        {
            return Err(PushRegistrationError::InvalidInput);
        }
        Ok(Self(token))
    }
}

/// Состояние разрешения и поставщика адреса Android.
pub enum FcmDelivery {
    Denied,            // Пользователь или ОС запрещает доставку.
    Unavailable,       // Установка не получила адрес FCM.
    Allowed(FcmToken), // Подтверждённый системный токен.
}

/// Адрес, подготовленный для одного сетевого запроса.
struct PushAddress {
    transport: &'static str,  // Имя транспорта из контракта Workspace.
    token: Zeroizing<String>, // Токен в исходном формате транспорта.
}

/// Результат проверки разрешения до обращения к Workspace.
enum Delivery {
    Denied,               // Текущую регистрацию нужно отозвать.
    Unavailable,          // Получение токена ещё невозможно.
    Allowed(PushAddress), // Можно сверить регистрацию.
}

/// Выбирает серверную настройку и значение поля platform.
#[derive(Clone, Copy)]
enum Platform {
    Ios,     // Публичный флаг APNs.
    Android, // Флаг FCM и UUID установки Workspace.
}

/// Итог сверки для одного входа и приложения.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PushRegistrationStatus {
    Registered(Uuid),    // Workspace подтвердил регистрацию с этим UUID.
    PermissionDenied,    // Доставка запрещена на устройстве.
    ServerDisabled,      // Сервер не объявляет поддержку выбранного транспорта.
    ProviderUnavailable, // Установка не получила токен поставщика.
}

/// Ошибка сверки. Детали HTTP-ответов и секреты остаются внутри ядра.
#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
pub enum PushRegistrationError {
    #[error("invalid push registration input")]
    InvalidInput, // Неподходящий токен или идентификатор приложения.
    #[error("push registration belongs to a stale session")]
    StaleSession, // Вход или его поколение изменились.
    #[error("push registration storage is unavailable")]
    Storage, // Журнал или ключ недоступен.
    #[error("push registration is temporarily unavailable")]
    Retryable, // Сетевой сбой или временный отказ сервера.
    #[error("Workspace rejected the push registration")]
    Rejected, // Сервер вернул ошибку запроса или неверный ответ.
}

impl From<StoreError> for PushRegistrationError {
    /// Убирает платформенные детали хранилища.
    fn from(_: StoreError) -> Self {
        Self::Storage
    }
}

impl From<AuthError> for PushRegistrationError {
    /// Отличает временный сбой входа от устаревшего контекста.
    fn from(error: AuthError) -> Self {
        match error {
            AuthError::Storage(_) => Self::Storage,
            AuthError::Iam(IamError::Temporary) | AuthError::WorkerUnavailable => Self::Retryable,
            _ => Self::StaleSession,
        }
    }
}

/// Подтверждённый вход и необязательное продолжение удаления регистраций прежнего входа.
pub struct PushLogin {
    pub owner: OwnerContext,           // Подтверждённый владелец нового входа.
    pub generation: SessionGeneration, // Поколение нового входа.
    pub retirement: Option<PushRetirement>, // Сетевое удаление после немедленного локального отзыва.
}

/// Отозванные регистрации прежнего входа и временный доступ для одного DELETE-цикла.
pub struct PushRetirement {
    owner: OwnerContext,       // Только исходный владелец.
    access: Zeroizing<String>, // Действующий токен прежнего входа. Никогда не сохраняется.
    ids: Vec<Uuid>,            // Уже отозванные локально UUID.
}

/// Управляет регистрациями одного системного профиля.
pub struct PushRegistration {
    http: PushHttp, // HTTPS-клиент, который никогда не переходит по редиректам.
    store: Arc<dyn SecretStore>, // Защищённое хранилище журнала и отдельных ключей превью.
    coordination: &'static Coordination, // Общие блокировки при закрытии и повторном открытии профиля.
    closed: AtomicBool,                  // Запрещает работу после закрытия исходного профиля.
}

/// Общие блокировки нужны, пока старый сетевой запрос может завершаться в другом экземпляре профиля.
#[derive(Default)]
struct Coordination {
    network: Mutex<HashMap<AccountId, Weak<AsyncMutex<()>>>>, // Упорядочивает сетевые операции аккаунта.
    journal: Mutex<()>, // Не позволяет старому профилю менять записи после закрытия.
}

impl PushRegistration {
    /// Подключает защищённое хранилище и обычное доверие HTTPS.
    pub fn new(store: Arc<dyn SecretStore>) -> Result<Self, PushRegistrationError> {
        Self::with_certificate(store, None)
    }

    /// Подключает отдельный корень доверия для сервера частной организации или теста.
    pub fn with_private_ca(
        store: Arc<dyn SecretStore>,
        certificate_der: &[u8],
    ) -> Result<Self, PushRegistrationError> {
        let certificate = Certificate::from_der(certificate_der)
            .map_err(|_| PushRegistrationError::InvalidInput)?;
        Self::with_certificate(store, Some(certificate))
    }

    /// Собирает одинаковый клиент для системного и явно заданного доверия.
    fn with_certificate(
        store: Arc<dyn SecretStore>,
        certificate: Option<Certificate>,
    ) -> Result<Self, PushRegistrationError> {
        static COORDINATION: OnceLock<Coordination> = OnceLock::new();
        Ok(Self {
            http: PushHttp::new(certificate)?,
            store,
            coordination: COORDINATION.get_or_init(Coordination::default),
            closed: AtomicBool::new(false),
        })
    }

    /// Отзывает разрешение старого профиля менять журнал и подтверждать работу после закрытия.
    pub fn close(&self) {
        let _journal = self.coordination.journal.lock().unwrap();
        self.closed.store(true, Ordering::Relaxed);
    }

    /// Завершает выбор проекта на рабочем потоке и сразу отзывает ключи заменённого входа.
    pub fn complete_login(
        &self,
        auth: &Auth,
        attempt: LoginAttemptId,
        project_id: &str,
    ) -> Result<PushLogin, AuthError> {
        let (owner, generation, displaced) = auth.complete_login_inner(
            attempt,
            project_id,
            Some(|previous: &DisplacedSession| {
                self.refresh_displaced_access(auth, previous);
            }),
        )?;
        let retirement = displaced.and_then(|previous| {
            let ids = self.retire_displacement(auth, &previous.login).ok()?;
            if ids.is_empty() {
                return None;
            }
            Some(PushRetirement {
                owner: previous.login.owner,
                access: previous.access?,
                ids,
            })
        });
        Ok(PushLogin {
            owner,
            generation,
            retirement,
        })
    }

    /// Повторяет локальный отзыв после сбоя хранилища или перезапуска, без старого токена доступа.
    pub fn resume_displacements(&self, auth: &Auth) {
        self.retry_local_displacements(auth, None);
    }

    /// Повторяет подтверждённые замены одного аккаунта или всего профиля.
    fn retry_local_displacements(&self, auth: &Auth, account_id: Option<&AccountId>) {
        for displaced in auth.displaced_push_logins(account_id) {
            let _ = self.retire_displacement(auth, &displaced);
        }
    }

    /// Не удаляет маркер Auth, пока отзыв UUID и удаление локальных ключей не подтверждены.
    fn retire_displacement(
        &self,
        auth: &Auth,
        displaced: &DisplacedPushLogin,
    ) -> Result<Vec<Uuid>, PushRegistrationError> {
        let _guard = self.coordination.journal.lock().unwrap();
        self.check_open()?;
        let mut journal = Journal::load(self.store.as_ref(), &displaced.owner)?;
        journal.retire_login(displaced.login)?;
        if journal.forget_keys().is_ok() {
            let _ = auth.confirm_push_displacement(displaced);
        }
        // Даже если Keychain не удалил ключ, сервер ещё может прекратить доставку.
        Ok(journal.pending().to_vec())
    }

    /// Обновляет истёкший токен старого входа, пока для его владельца есть работа по снятию.
    fn refresh_displaced_access(&self, auth: &Auth, previous: &DisplacedSession) {
        let owner = &previous.login.owner;
        let needs_removal = {
            let _guard = self.coordination.journal.lock().unwrap();
            self.check_open().is_ok()
                && Journal::load(self.store.as_ref(), owner)
                    .is_ok_and(|journal| journal.needs_removal(previous.login.login))
        };
        if needs_removal
            && let Ok(runtime) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
        {
            runtime.block_on(async {
                let _ = tokio::time::timeout(
                    REPLACEMENT_REFRESH_TIMEOUT,
                    auth.access_token_for_generation(
                        owner,
                        Service::Messenger,
                        previous.generation,
                    ),
                )
                .await;
            });
        }
    }

    /// Пробует снять уже отозванные регистрации со старым токеном, пока он ещё принимается.
    pub async fn finish_retirement(&self, retirement: PushRetirement) {
        let lock = self.lock_for(&retirement.owner.account_id);
        let cleanup = async {
            let _guard = lock.lock().await;
            for id in retirement.ids {
                if self.check_open().is_err() {
                    break;
                }
                if self
                    .http
                    .delete(&retirement.owner, &retirement.access, id)
                    .await
                    .is_ok()
                {
                    let _journal = self.coordination.journal.lock().unwrap();
                    if self.check_open().is_ok()
                        && let Ok(mut journal) =
                            Journal::load(self.store.as_ref(), &retirement.owner)
                    {
                        let _ = journal.confirm_removal(id);
                    }
                }
            }
        };
        let _ = tokio::time::timeout(REMOVAL_TIMEOUT, cleanup).await;
    }

    /// Создаёт или обновляет запись. Повторный вызов отправляет PUT даже для прежнего адреса APNs.
    pub async fn reconcile(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        application_id: &str,
        delivery: ApnsDelivery,
    ) -> Result<PushRegistrationStatus, PushRegistrationError> {
        let delivery = match delivery {
            ApnsDelivery::Denied => Delivery::Denied,
            ApnsDelivery::Allowed { environment, token } => Delivery::Allowed(PushAddress {
                transport: match environment {
                    ApnsEnvironment::Sandbox => "apns_sandbox",
                    ApnsEnvironment::Production => "apns",
                },
                token: token.hex(),
            }),
        };
        self.reconcile_address(
            auth,
            owner,
            generation,
            application_id,
            Platform::Ios,
            delivery,
        )
        .await
    }

    /// Сверяет FCM по тому же журналу, что APNs, сохраняя исходный текст адреса.
    pub async fn reconcile_fcm(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        application_id: &str,
        delivery: FcmDelivery,
    ) -> Result<PushRegistrationStatus, PushRegistrationError> {
        let delivery = match delivery {
            FcmDelivery::Denied => Delivery::Denied,
            FcmDelivery::Unavailable => Delivery::Unavailable,
            FcmDelivery::Allowed(token) => Delivery::Allowed(PushAddress {
                transport: "fcm",
                token: token.0,
            }),
        };
        self.reconcile_address(
            auth,
            owner,
            generation,
            application_id,
            Platform::Android,
            delivery,
        )
        .await
    }

    /// Сверяет разрешение, настройки сервера и точный вход под блокировкой аккаунта.
    async fn reconcile_address(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        application_id: &str,
        platform: Platform,
        delivery: Delivery,
    ) -> Result<PushRegistrationStatus, PushRegistrationError> {
        if application_id.is_empty()
            || application_id.len() > 255
            || !application_id.bytes().all(|byte| {
                byte.is_ascii_alphanumeric()
                    || matches!(byte, b'.' | b'-')
                    || matches!(platform, Platform::Android) && byte == b'_'
            })
        {
            return Err(PushRegistrationError::InvalidInput);
        }
        let lock = self.lock_for(&owner.account_id);
        let _guard = lock.lock().await;
        self.check_open()?;
        let address = match delivery {
            Delivery::Denied => {
                self.update_journal(auth, owner, generation, |journal| {
                    journal.retire(Some(application_id))
                })?;
                self.retry_deletes(auth, owner, generation).await?;
                return Ok(PushRegistrationStatus::PermissionDenied);
            }
            Delivery::Unavailable => {
                auth.with_confirmed_generation(owner, generation, || ())?;
                self.retry_local_displacements(auth, Some(&owner.account_id));
                self.retry_deletes(auth, owner, generation).await?;
                return Ok(PushRegistrationStatus::ProviderUnavailable);
            }
            Delivery::Allowed(address) => address,
        };
        auth.with_confirmed_generation(owner, generation, || ())?;
        let supported = self.http.support(owner, platform).await;
        auth.with_confirmed_generation(owner, generation, || ())?;
        let support = supported?;
        if matches!(support, http::Support::Disabled) {
            self.update_journal(auth, owner, generation, |journal| {
                journal.retire(Some(application_id))
            })?;
            self.retry_deletes(auth, owner, generation).await?;
            return Ok(PushRegistrationStatus::ServerDisabled);
        }

        if let http::Support::Fcm(installation) = support {
            let access = auth
                .access_token_for_generation(owner, Service::Messenger, generation)
                .await?;
            let verified = self.http.verify_fcm_owner(owner, &access).await;
            self.check_open()?;
            auth.with_confirmed_generation(owner, generation, || ())?;
            verified?;
            self.update_journal(auth, owner, generation, |journal| {
                journal.adopt_fcm_installation(application_id, installation)
            })?;
        }
        self.retry_deletes(auth, owner, generation).await?;
        let access = auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await?;
        let registration = self.update_journal(auth, owner, generation, |journal| {
            journal.registration(application_id)
        })?;
        let result = self
            .http
            .put(owner, &access, &registration, platform, address)
            .await;
        self.check_open()?;
        auth.with_confirmed_generation(owner, generation, || ())?;
        result?;
        Ok(PushRegistrationStatus::Registered(registration.id))
    }

    /// Повторяет снятие ранее отозванных UUID только при восстановленном входе исходного владельца.
    pub async fn retry_removals(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<(), PushRegistrationError> {
        self.retry_local_displacements(auth, Some(&owner.account_id));
        let lock = self.lock_for(&owner.account_id);
        let _guard = lock.lock().await;
        self.retry_deletes(auth, owner, generation).await
    }

    /// Отзывает локальные ключи, пробует снять регистрации и завершает обычный выход.
    pub async fn logout(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<(), AuthError> {
        let lock = self.lock_for(&owner.account_id);
        let cleanup = async {
            let guard = lock.lock().await;
            if self
                .update_journal(auth, owner, generation, |journal| journal.retire(None))
                .is_ok()
            {
                let _ = self.retry_deletes(auth, owner, generation).await;
            }
            guard
        };
        // Не задерживаем выход при потерянной сети или уже запущенном PUT. После таймаута
        // оставляем UUID в журнале, чтобы удалить его при следующем входе того же владельца.
        let _guard = tokio::time::timeout(REMOVAL_TIMEOUT, cleanup).await;
        {
            let _journal = self.coordination.journal.lock().unwrap();
            self.check_open()
                .map_err(|_| AuthError::SessionUnavailable)?;
            auth.logout_generation_with(owner, generation, || {
                // Проверяем поколение под блокировкой Auth. При сбое хранилища Auth
                // сохранит UUID самого входа, чтобы позднее отозвать только его ключи.
                let mut journal = Journal::load(self.store.as_ref(), owner)?;
                journal.retire(None)?;
                journal.forget_keys()
            })?;
        }
        self.retry_local_displacements(auth, Some(&owner.account_id));
        Ok(())
    }

    /// Выполняет чтение и изменение журнала под проверкой действующего входа.
    fn update_journal<T>(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
        update: impl FnOnce(&mut Journal<'_>) -> Result<T, StoreError>,
    ) -> Result<T, PushRegistrationError> {
        let _journal = self.coordination.journal.lock().unwrap();
        self.check_open()?;
        auth.with_login_instance(owner, generation, |login| {
            let mut journal = Journal::load(self.store.as_ref(), owner)?;
            journal.adopt_login(login)?;
            update(&mut journal)
        })?
        .map_err(Into::into)
    }

    /// Удаляет локальные ключи и отправляет DELETE. Сетевой сбой сохраняет очередь для повтора.
    async fn retry_deletes(
        &self,
        auth: &Auth,
        owner: &OwnerContext,
        generation: SessionGeneration,
    ) -> Result<(), PushRegistrationError> {
        let ids = self.update_journal(auth, owner, generation, |journal| {
            journal.forget_keys()?;
            Ok(journal.pending().to_vec())
        })?;
        if ids.is_empty() {
            return Ok(());
        }
        let access = match auth
            .access_token_for_generation(owner, Service::Messenger, generation)
            .await
        {
            Ok(access) => access,
            Err(error) => {
                let error = PushRegistrationError::from(error);
                return match error {
                    PushRegistrationError::Retryable => Ok(()),
                    _ => Err(error),
                };
            }
        };
        for id in ids {
            self.check_open()?;
            auth.with_confirmed_generation(owner, generation, || ())?;
            if self.http.delete(owner, &access, id).await.is_ok() {
                self.update_journal(auth, owner, generation, |journal| {
                    journal.confirm_removal(id)
                })?;
            }
        }
        self.check_open()?;
        auth.with_confirmed_generation(owner, generation, || ())
            .map_err(Into::into)
    }

    /// После закрытия старый профиль может только дождаться завершения принятого HTTPS-запроса.
    fn check_open(&self) -> Result<(), PushRegistrationError> {
        if self.closed.load(Ordering::Relaxed) {
            return Err(PushRegistrationError::StaleSession);
        }
        Ok(())
    }

    /// Сериализует регистрации и выход исходного аккаунта, не задерживая другие аккаунты.
    fn lock_for(&self, account_id: &AccountId) -> Arc<AsyncMutex<()>> {
        let mut locks = self.coordination.network.lock().unwrap();
        if let Some(lock) = locks.get(account_id).and_then(Weak::upgrade) {
            return lock;
        }
        locks.retain(|_, lock| lock.strong_count() > 0);
        let lock = Arc::new(AsyncMutex::new(()));
        locks.insert(account_id.clone(), Arc::downgrade(&lock));
        lock
    }
}

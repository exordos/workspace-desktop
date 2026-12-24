//! Открывает общий профиль Android и передаёт Kotlin команды входа и выбора аккаунта.

mod media_cache;

use std::{
    path::Path,
    sync::{Arc, Mutex},
};

use tokio::sync::{Semaphore, watch};
use workspace_core::{
    auth::{Auth, JsonAccountStore, LoginAttemptId, SessionRecoveryControl},
    bootstrap::{ChatCatalog, chat_catalog},
    calendar::CalendarClient,
    context::SessionGeneration,
    iam_http::WorkspaceIamHttp,
    mail::MailClient,
    messenger::MessengerSource,
    runtime::Runtime,
    storage::{Storage, media::MediaCachePolicy},
    sync::Sync as WorkspaceSync,
};

use crate::{
    login::{LoginAttempt, LoginError, PendingLogin},
    mail_attachment_route::MailAttachmentRoutes,
    profile_runtime::ProfileRuntime,
    secret_store::{AndroidSecretStore, AndroidSecrets},
    session::{OwnerContext, SessionError, SessionSnapshot, SessionSubscription},
};

/// Общие службы одного локального профиля с независимыми аккаунтами внутри Auth.
pub(crate) struct ProfileServices {
    pub(crate) auth: Auth,           // Сессии, поколения и токены всех разделов.
    pub(crate) catalog: ChatCatalog, // Снимки каталога из общего Bootstrap.
    pub(crate) mail: MailClient,     // Почтовые операции с тем же Auth.
    pub(crate) calendar: CalendarClient, // Операции календаря с тем же Auth.
    pub(crate) source: Arc<MessengerSource>, // Запросы истории и отправки к общему Messenger.
    pub(crate) sync: Arc<WorkspaceSync>, // Окна истории, отправка и уведомления об изменениях.
    pub(crate) storage: Arc<Storage>, // Хранилище профиля, включая устойчивые резервы отправки писем.
    pub(crate) attachment_staging: Arc<Semaphore>, // Ограничивает число одновременных подготовок файлов.
    pub(crate) mail_downloads: Arc<Semaphore>, // Ограничивает загрузки и удерживаемые оригиналы почты.
    pub(crate) mail_attachment_routes: MailAttachmentRoutes, // Отзывает открытые почтовые копии при изменениях.
    pub(crate) media_closed: watch::Sender<bool>,            // Отзывает файлы при закрытии профиля.
    runtime: ProfileRuntime, // Восстановление и фоновое чтение событий.
}

/// Рабочий профиль приложения, который используется всеми Kotlin-экранами.
#[derive(uniffi::Object)]
pub struct WorkspaceProfile {
    services: Mutex<Option<Arc<ProfileServices>>>, // None после закрытия профиля.
}

impl ProfileServices {
    /// Запускает принятую Core работу на исполнителе текущего профиля.
    pub(crate) fn enter_realtime(&self) -> tokio::runtime::EnterGuard<'_> {
        self.runtime.enter()
    }
}

impl WorkspaceProfile {
    /// Подключает клиенты разделов к одному Auth и одной базе профиля.
    fn new(
        path: &Path,
        auth: Auth,
        storage: Arc<Storage>,
        source: Arc<MessengerSource>,
        mail: MailClient,
        calendar: CalendarClient,
    ) -> Result<Arc<Self>, SessionError> {
        let (catalog, startup) = chat_catalog(source.catalog(storage.clone()));
        let sync = Arc::new(
            WorkspaceSync::with_media_cache(
                auth.clone(),
                storage.clone(),
                path.join("media"),
                MediaCachePolicy::default(),
            )
            .map_err(|_| SessionError::Storage)?,
        );
        let runtime = Runtime::new(sync.clone(), vec![source.clone()])
            .map_err(|_| SessionError::WorkerUnavailable)?;
        let runtime = ProfileRuntime::new(runtime, startup)?;
        Ok(Arc::new(Self {
            services: Mutex::new(Some(Arc::new(ProfileServices {
                auth,
                catalog,
                mail,
                calendar,
                source,
                sync,
                storage,
                attachment_staging: Arc::new(Semaphore::new(2)),
                mail_downloads: Arc::new(Semaphore::new(2)),
                mail_attachment_routes: MailAttachmentRoutes::default(),
                media_closed: watch::channel(false).0,
                runtime,
            }))),
        }))
    }

    /// Передаёт существующие службы разделу, пока профиль открыт.
    pub(crate) fn services(&self) -> Result<Arc<ProfileServices>, SessionError> {
        self.services
            .lock()
            .unwrap()
            .clone()
            .ok_or(SessionError::Closed)
    }
}

/// Открывает приватное хранилище и готовит единый Auth с разделами.
#[uniffi::export(async_runtime = "tokio")]
pub async fn open_profile(
    profile_path: String,
    secrets: Arc<dyn AndroidSecretStore>,
) -> Result<Arc<WorkspaceProfile>, SessionError> {
    on_blocking(move || {
        let path = Path::new(&profile_path);
        if !path.is_absolute() {
            return Err(SessionError::Storage);
        }
        let accounts = JsonAccountStore::open(path).map_err(|_| SessionError::Storage)?;
        let storage = Arc::new(
            Storage::open(path.join("messenger.sqlite3")).map_err(|_| SessionError::Storage)?,
        );
        let auth = Auth::new(
            Arc::new(WorkspaceIamHttp::new()),
            Arc::new(accounts),
            Arc::new(AndroidSecrets(secrets)),
        );
        let source = Arc::new(MessengerSource::new().map_err(|_| SessionError::WorkerUnavailable)?);
        let mail = MailClient::new(auth.clone()).map_err(|_| SessionError::WorkerUnavailable)?;
        let calendar =
            CalendarClient::new(auth.clone()).map_err(|_| SessionError::WorkerUnavailable)?;
        WorkspaceProfile::new(path, auth, storage, source, mail, calendar)
    })
    .await?
}

#[uniffi::export(async_runtime = "tokio")]
impl WorkspaceProfile {
    /// Проверяет учётные данные вне главного потока и возвращает проекты без токенов.
    pub async fn begin_login(
        &self,
        server: String,
        login: String,
        password: String,
        otp: Option<String>,
    ) -> Result<LoginAttempt, LoginError> {
        let services = self.services()?;
        let pending = on_blocking(move || {
            let auth = &services.auth;
            let attempt = auth.begin_login(&server, &login, &password, otp.as_deref());
            auth.prepare_login_form(attempt, otp.as_deref())
                .map(|attempt| PendingLogin::new(auth.clone(), attempt))
                .map_err(LoginError::from)
        })
        .await??;
        self.services()?;
        Ok(pending.deliver())
    }

    /// Готовит повторный вход только для сохранённого владельца и проекта.
    pub async fn begin_session_recovery(
        &self,
        owner: OwnerContext,
        generation: u64,
        login: String,
        password: String,
        otp: Option<String>,
    ) -> Result<LoginAttempt, LoginError> {
        let services = self.services()?;
        let pending = on_blocking(move || {
            let auth = &services.auth;
            let attempt = auth.begin_session_recovery(
                &owner.into(),
                SessionGeneration(generation),
                &login,
                &password,
                otp.as_deref(),
                SessionRecoveryControl::default(),
            );
            auth.prepare_login_form(attempt, otp.as_deref())
                .map(|attempt| PendingLogin::new(auth.clone(), attempt))
                .map_err(LoginError::from)
        })
        .await??;
        self.services()?;
        Ok(pending.deliver())
    }

    /// Подтверждает проект и возвращает снимок именно записанного поколения.
    pub async fn complete_login(
        &self,
        attempt_id: u64,
        project_id: String,
    ) -> Result<SessionSnapshot, LoginError> {
        let services = self.services()?;
        let confirmed = on_blocking(move || {
            let auth = &services.auth;
            let (owner, generation) =
                auth.complete_login_with_generation(LoginAttemptId(attempt_id), &project_id)?;
            auth.snapshot()
                .into_iter()
                .find(|snapshot| snapshot.context == owner && snapshot.generation == generation)
                .map(SessionSnapshot::from)
                .ok_or(LoginError::AttemptUnavailable)
        })
        .await??;
        self.services()?;
        Ok(confirmed)
    }

    /// Отзывает попытку при закрытии формы или смене маршрута.
    pub fn cancel_login(&self, attempt_id: u64) {
        if let Ok(services) = self.services() {
            services.auth.cancel_login(LoginAttemptId(attempt_id));
        }
    }

    /// Возвращает текущее состояние и последующие изменения одного общего Auth.
    pub fn subscribe_to_sessions(&self) -> Result<Arc<SessionSubscription>, SessionError> {
        Ok(Arc::new(SessionSubscription::new(&self.services()?.auth)))
    }

    /// Запускает Bootstrap и ждёт результат восстановления сохранённых аккаунтов.
    pub async fn restore(&self) -> Result<(), SessionError> {
        self.services()?.runtime.restore().await
    }

    /// Повторяет восстановление конкретного временно недоступного поколения.
    pub async fn retry_session(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<(), SessionError> {
        self.services()?
            .auth
            .retry_session(&owner.into(), SessionGeneration(generation))
            .await?;
        Ok(())
    }

    /// Закрывает только выбранное поколение и завершает удаление секретов.
    pub async fn logout(&self, owner: OwnerContext, generation: u64) -> Result<(), SessionError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        on_blocking(move || {
            let result = services.auth.logout_generation(&owner, generation);
            services
                .mail_attachment_routes
                .close_session(&owner, generation);
            result
        })
        .await??;
        Ok(())
    }

    /// Получает сохранённый выбор для сопоставления со снимками сессий.
    pub async fn preferred_account(&self) -> Result<Option<String>, SessionError> {
        let services = self.services()?;
        let account = on_blocking(move || services.auth.preferred_account()).await??;
        Ok(account.map(|account| account.0))
    }

    /// Сохраняет выбор только для актуального активного входа.
    pub async fn save_preferred_account(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<(), SessionError> {
        let services = self.services()?;
        on_blocking(move || {
            services
                .auth
                .save_preferred_account(&owner.into(), SessionGeneration(generation))
        })
        .await??;
        Ok(())
    }

    /// Выбирает запасной аккаунт, когда прежнего выбора больше нет.
    pub async fn save_fallback_account(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<String, SessionError> {
        let services = self.services()?;
        let selected = on_blocking(move || {
            services
                .auth
                .save_fallback_account(&owner.into(), SessionGeneration(generation))
        })
        .await??;
        Ok(selected.0)
    }

    /// Сообщает Core о возврате приложения на передний план.
    pub fn wake_realtime(&self) -> Result<(), SessionError> {
        self.services()?.runtime.wake()
    }

    /// Будит общий поток и перечитывает каталог выбранного входа после возврата в приложение.
    pub fn resume_workspace(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<(), SessionError> {
        let services = self.services()?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        services.runtime.wake()?;
        let accepted = services
            .auth
            .with_confirmed_generation(&owner, generation, || {
                services.catalog.refresh(owner.clone(), generation)
            })?;
        if !accepted {
            return Err(SessionError::WorkerUnavailable);
        }
        Ok(())
    }

    /// Закрывает профиль и ждёт завершения фоновой синхронизации.
    pub async fn shutdown(&self) -> Result<(), SessionError> {
        let services = {
            let mut profile = self.services.lock().unwrap();
            if let Some(services) = profile.as_ref() {
                services.media_closed.send_replace(true);
            }
            profile.take()
        };
        if let Some(services) = services {
            services.mail_attachment_routes.close_all();
            on_blocking(move || services.runtime.stop()).await??;
        }
        Ok(())
    }
}

/// Выполняет операции диска и блокирующего IAM вне текущего потока.
async fn on_blocking<T: Send + 'static>(
    operation: impl FnOnce() -> T + Send + 'static,
) -> Result<T, SessionError> {
    tokio::task::spawn_blocking(operation)
        .await
        .map_err(|_| SessionError::WorkerUnavailable)
}

#[cfg(test)]
mod tests;

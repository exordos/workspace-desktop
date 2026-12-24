//! Подключает системный профиль к одному Auth и отдаёт Swift команды и снимки сессий.
//! Здесь описаны срок жизни объекта, команды и выполнение блокирующей работы.

use std::{
    future::Future,
    sync::{Arc, Mutex, Weak},
    thread,
};

use futures::{channel::oneshot, executor::block_on};
use workspace_core::{
    auth::{Auth, LoginAttemptId},
    bootstrap,
    calendar::{CalendarClient, CalendarRange},
    context::{OwnerContext as CoreOwnerContext, SessionGeneration},
    mail::MailClient,
    push_registration::PushRegistration,
};

use crate::{
    calendar::{
        self, CalendarSession, MobileCalendarError, MobileCalendarEvent, MobileCalendarEventRef,
        MobileCalendarRow,
    },
    catalog::MobileChatListSubscription,
    folders::MobileFolderSubscription,
    history::{HistoryServices, MobileHistoryError, MobileHistorySubscription},
    incoming_links::{MobileWorkspaceTopicLink, resolve_workspace_topic_link},
    login::{LoginAttempt, LoginError, OwnerContext, begin_with_auth},
    mail::{
        self, MailSession, MobileMailCursor, MobileMailError, MobileMailInbox, MobileMailMessage,
        MobileMailMessageRef, MobileMailPage,
    },
    profile_runtime::ProfileRuntime,
    push_registration::{
        MobilePushDelivery, MobilePushRegistrationError, MobilePushRegistrationStatus,
        on_push_worker,
    },
    session::{SessionError, SessionSnapshot, SessionSubscription},
};

/// Авторизация мобильного приложения, которую оболочка открывает для системного профиля.
#[derive(uniffi::Object)]
pub struct MobileAuth {
    cache_reset: Option<(std::path::PathBuf, Weak<workspace_core::storage::Storage>)>, // База и ссылка для ожидания закрытия перед очисткой.
    state: Arc<Mutex<Option<OpenAuth>>>, // None после закрытия профиля.
    push: Option<Arc<PushRegistration>>, // Сверка APNs системного профиля. Тесты могут открывать профиль без неё.
    pub(crate) topic_notification_locks: Arc<
        Mutex<
            std::collections::HashSet<(
                workspace_core::context::OwnerContext,
                uuid::Uuid,
                uuid::Uuid,
            )>,
        >,
    >, // Незавершённые изменения тем этого профиля.
    calendar_profile: Arc<()>,           // Различает ссылки календаря разных экземпляров профиля.
    #[cfg(test)]
    calendar_ca: Option<Vec<u8>>, // Корневой сертификат локального HTTPS-календаря.
    mail_profile: Arc<()>,               // Различает ссылки разных экземпляров профиля.
    mail_client: Arc<Mutex<MailClientCache>>, // Общие блокировки почтовых команд профиля.
    #[cfg(test)]
    mail_ca: Option<Vec<u8>>, // Корневой сертификат локального HTTPS-сервера.
}

/// Хранит общий клиент до закрытия профиля.
#[derive(Default)]
struct MailClientCache {
    client: Option<MailClient>, // Клиент с общими блокировками команд.
    closed: bool,               // После закрытия новые клиенты не создаются.
}

/// Общий Auth и открытые подписки одной оболочки.
struct OpenAuth {
    auth: Auth, // Вход, выход и восстановление этого профиля.
    subscriptions: Vec<Weak<SessionSubscription>>, // Подписки на сессии рабочего профиля.
    history: Option<HistoryServices>, // Источник истории системного профиля.
    history_subscriptions: Vec<Weak<MobileHistorySubscription>>, // Окна истории рабочего профиля.
    runtime: Option<ProfileRuntime>, // Фоновая работа профиля. Тесты Auth могут открыть профиль без неё.
    folder_subscriptions: Vec<Weak<MobileFolderSubscription>>, // Подписки на папки рабочего профиля.
    chat_subscriptions: Vec<Weak<MobileChatListSubscription>>, // Подписки на чаты рабочего профиля.
    mail_subscriptions: Vec<Weak<crate::MobileMailSubscription>>, // Подписки на почту.
}

impl MobileAuth {
    /// Создаёт мост к переданному Auth. В тестах можно подставить управляемые адаптеры.
    #[cfg(test)]
    pub(crate) fn with_auth(auth: Auth) -> Self {
        Self::with_profile(auth, None, None)
    }

    /// Подключает авторизацию, каталог и историю к одному сроку жизни системного профиля.
    pub(crate) fn with_profile(
        auth: Auth,
        runtime: Option<ProfileRuntime>,
        history: Option<HistoryServices>,
    ) -> Self {
        Self {
            cache_reset: None,
            push: None,
            topic_notification_locks: Arc::new(Mutex::new(std::collections::HashSet::new())),
            calendar_profile: Arc::new(()),
            #[cfg(test)]
            calendar_ca: None,
            mail_profile: Arc::new(()),
            mail_client: Arc::new(Mutex::new(MailClientCache::default())),
            #[cfg(test)]
            mail_ca: None,
            state: Arc::new(Mutex::new(Some(OpenAuth {
                auth,
                subscriptions: Vec::new(),
                runtime,
                history,
                history_subscriptions: Vec::new(),
                chat_subscriptions: Vec::new(),
                folder_subscriptions: Vec::new(),
                mail_subscriptions: Vec::new(),
            }))),
        }
    }

    /// Возвращает сервисы только для выбранного и подтверждённого входа.
    pub(crate) fn selected_encrypted_services(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<
        (
            HistoryServices,
            workspace_core::messenger::encryption::EncryptionActivation,
        ),
        crate::MobileDirectChatError,
    > {
        let state = self.state.lock().unwrap();
        let profile = state
            .as_ref()
            .ok_or(crate::MobileDirectChatError::StaleSession)?;
        let services = profile
            .history
            .clone()
            .ok_or(crate::MobileDirectChatError::Unavailable)?;
        let owner: workspace_core::context::OwnerContext = owner.into();
        if profile.auth.preferred_account().ok().flatten().as_ref() != Some(&owner.account_id) {
            return Err(crate::MobileDirectChatError::StaleSession);
        }
        let generation = SessionGeneration(generation);
        let activation = profile
            .auth
            .with_confirmed_generation(&owner, generation, || {
                services.encryption.select_session(Some(
                    workspace_core::messenger::encryption::EncryptionSession {
                        owner: owner.clone(),
                        generation,
                        device_id: services.device_id,
                    },
                ))
            })
            .ok()
            .flatten()
            .ok_or(crate::MobileDirectChatError::StaleSession)?;
        Ok((services, activation))
    }

    /// Передаёт сервисы профиля для поиска и открытия личного чата.
    pub(crate) fn direct_chat_services(&self) -> Option<(Auth, HistoryServices)> {
        let open = self.state.lock().unwrap();
        let profile = open.as_ref()?;
        Some((profile.auth.clone(), profile.history.clone()?))
    }

    /// Ставит повтор снятия после восстановления или возвращения приложения.
    fn retry_push_removals(&self, auth: Auth) {
        let Some(push) = self.push.clone() else {
            return;
        };
        #[cfg(any(target_os = "ios", test))]
        if let Some(executor) = self
            .state
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|profile| profile.runtime.as_ref())
            .map(|runtime| runtime.executor.clone())
        {
            executor.spawn(async move {
                push.resume_displacements(&auth);
                futures::future::join_all(
                    auth.snapshot()
                        .into_iter()
                        .filter(|session| {
                            session.status == workspace_core::auth::SessionStatus::Active
                        })
                        .map(|session| {
                            let push = &push;
                            let auth = &auth;
                            async move {
                                let _ = push
                                    .retry_removals(auth, &session.context, session.generation)
                                    .await;
                            }
                        }),
                )
                .await;
            });
            return;
        }
        let _ = (push, auth);
    }

    /// Сохраняет вход на рабочем потоке и передаёт серверное снятие прежних пушей фону.
    async fn complete_project_login(
        &self,
        attempt: LoginAttemptId,
        project: String,
    ) -> Result<(CoreOwnerContext, SessionGeneration), LoginError> {
        let auth = self.auth().ok_or(LoginError::Closed)?;
        let worker_auth = auth.clone();
        let push = self.push.clone();
        let result = on_worker(move || {
            let Some(push) = push else {
                return worker_auth.complete_login_with_generation(attempt, &project);
            };
            let login = push.complete_login(&worker_auth, attempt, &project)?;
            if let Some(retirement) = login.retirement {
                crate::push_registration::finish_retirement(push, retirement);
            }
            Ok((login.owner, login.generation))
        })
        .await
        .ok_or(LoginError::WorkerUnavailable)??;
        self.retry_push_removals(auth);
        Ok(result)
    }

    /// Получает Auth для очередной команды, если профиль ещё открыт.
    fn auth(&self) -> Option<Auth> {
        self.state
            .lock()
            .unwrap()
            .as_ref()
            .map(|state| state.auth.clone())
    }
}

#[uniffi::export]
impl MobileAuth {
    /// Возвращает незавершённые создания защищённых каналов выбранного входа.
    pub async fn pending_encrypted_channels(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<crate::MobilePendingEncryptedChannel>, crate::MobileDirectChatError> {
        crate::encrypted_creation::pending(self, owner, generation).await
    }

    /// Сохраняет намерение создания до отправки на сервер.
    pub async fn stage_encrypted_channel(
        &self,
        owner: OwnerContext,
        generation: u64,
        name: String,
        description: String,
        members: Vec<String>,
    ) -> Result<String, crate::MobileDirectChatError> {
        crate::encrypted_creation::stage(self, owner, generation, name, description, members).await
    }

    /// Продолжает сохранённое создание с тем же UUID.
    pub async fn create_staged_encrypted_channel(
        &self,
        owner: OwnerContext,
        generation: u64,
        operation_id: String,
    ) -> Result<crate::MobileCreatedChannel, crate::MobileDirectChatError> {
        crate::encrypted_creation::create(self, owner, generation, operation_id).await
    }

    /// Подключает системные каталоги данных и кэша iOS. Записи аккаунтов читает restore.
    #[uniffi::constructor]
    pub fn new(
        application_support_path: String,
        caches_path: String,
    ) -> Result<Arc<Self>, SessionError> {
        let SystemProfile {
            auth,
            runtime,
            history,
            storage,
            push,
        } = open_system_profile(&application_support_path, &caches_path)?;
        let mut profile = Self::with_profile(auth, Some(runtime), Some(history));
        profile.push = Some(push);
        profile.cache_reset = Some((
            std::path::Path::new(&application_support_path)
                .join("Workspace")
                .join("messenger.sqlite3"),
            Arc::downgrade(&storage),
        ));
        Ok(Arc::new(profile))
    }

    /// Проверяет учётные данные в фоновом потоке и возвращает проекты без токенов.
    pub async fn begin_login(
        &self,
        server: String,
        login: String,
        password: String,
        otp: Option<String>,
    ) -> Result<LoginAttempt, LoginError> {
        let auth = self.auth().ok_or(LoginError::Closed)?;
        on_worker(move || begin_with_auth(&auth, &server, &login, &password, otp.as_deref()))
            .await
            .ok_or(LoginError::WorkerUnavailable)?
    }

    /// Сохраняет выбранный проект в системном профиле и возвращает его владельца.
    pub async fn complete_login(
        &self,
        attempt_id: u64,
        project_id: String,
    ) -> Result<OwnerContext, LoginError> {
        self.complete_project_login(LoginAttemptId(attempt_id), project_id)
            .await
            .map(|(owner, _)| owner.into())
    }

    /// Возвращает поколение, записанное этой попыткой, для проверки снимка перед переходом.
    pub async fn complete_login_with_generation(
        &self,
        attempt_id: u64,
        project_id: String,
    ) -> Result<SessionSnapshot, LoginError> {
        let (owner, generation) = self
            .complete_project_login(LoginAttemptId(attempt_id), project_id)
            .await?;
        Ok(SessionSnapshot {
            owner: owner.into(),
            generation: generation.0,
            status: crate::session::SessionStatus::Active,
        })
    }

    /// Отменяет незавершённую попытку в открытом профиле.
    pub fn cancel_login(&self, attempt_id: u64) {
        if let Some(auth) = self.auth() {
            auth.cancel_login(LoginAttemptId(attempt_id));
        }
    }

    /// Возвращает последнее опубликованное состояние без обращения к сети и диску.
    pub fn session_snapshot(&self) -> Result<Vec<SessionSnapshot>, SessionError> {
        let auth = self.auth().ok_or(SessionError::Closed)?;
        Ok(auth.snapshot().into_iter().map(Into::into).collect())
    }

    /// Читает идентификатор выбора профиля, который Swift сопоставит со снимком восстановления.
    pub fn preferred_account(&self) -> Result<Option<String>, SessionError> {
        let auth = self.auth().ok_or(SessionError::Closed)?;
        Ok(auth.preferred_account()?.map(|account_id| account_id.0))
    }

    /// Запоминает только владельца и поколение, которые всё ещё активны в общем Auth.
    pub fn save_preferred_account(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<(), SessionError> {
        let state = self.state.lock().unwrap();
        let profile = state.as_ref().ok_or(SessionError::Closed)?;
        let owner: workspace_core::context::OwnerContext = owner.into();
        let generation = SessionGeneration(generation);
        profile.auth.save_preferred_account(&owner, generation)?;
        if let Some(history) = &profile.history {
            history.encryption.select_session(Some(
                workspace_core::messenger::encryption::EncryptionSession {
                    owner,
                    generation,
                    device_id: history.device_id,
                },
            ));
        }
        Ok(())
    }

    /// После выхода заполняет пустой выбор активным входом и возвращает итоговый ID.
    pub fn save_fallback_account(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<String, SessionError> {
        let state = self.state.lock().unwrap();
        let profile = state.as_ref().ok_or(SessionError::Closed)?;
        let owner: workspace_core::context::OwnerContext = owner.into();
        let generation = SessionGeneration(generation);
        let account_id = profile.auth.save_fallback_account(&owner, generation)?;
        if account_id == owner.account_id
            && let Some(history) = &profile.history
        {
            history.encryption.select_session(Some(
                workspace_core::messenger::encryption::EncryptionSession {
                    owner,
                    generation,
                    device_id: history.device_id,
                },
            ));
        }
        Ok(account_id.0)
    }

    /// Создаёт подписку на первый и последующие снимки из того же Auth.
    pub fn subscribe_to_sessions(&self) -> Result<Arc<SessionSubscription>, SessionError> {
        let mut state = self.state.lock().unwrap();
        let state = state.as_mut().ok_or(SessionError::Closed)?;
        let subscription = Arc::new(SessionSubscription::subscribe(&state.auth));
        state.subscriptions.retain(|entry| entry.strong_count() > 0);
        state.subscriptions.push(Arc::downgrade(&subscription));
        Ok(subscription)
    }

    /// Подписывается на каталог одного подтверждённого входа.
    pub fn subscribe_to_chat_list(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Arc<MobileChatListSubscription>, SessionError> {
        let mut state = self.state.lock().unwrap();
        let state = state.as_mut().ok_or(SessionError::Closed)?;
        let worker = state
            .runtime
            .as_ref()
            .ok_or(SessionError::WorkerUnavailable)?;
        let subscription = Arc::new(MobileChatListSubscription::subscribe(
            &state.auth,
            &worker.catalog,
            owner.into(),
            SessionGeneration(generation),
        )?);
        state
            .chat_subscriptions
            .retain(|entry| entry.strong_count() > 0);
        state.chat_subscriptions.push(Arc::downgrade(&subscription));
        Ok(subscription)
    }

    /// Повторяет загрузку и ждёт публикации нового состояния каталога указанного входа.
    pub async fn retry_chat_list(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<(), SessionError> {
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        let catalog = {
            let state = self.state.lock().unwrap();
            let state = state.as_ref().ok_or(SessionError::Closed)?;
            let worker = state
                .runtime
                .as_ref()
                .ok_or(SessionError::WorkerUnavailable)?;
            state
                .auth
                .with_confirmed_generation(&owner, generation, || ())?;
            worker.catalog.clone()
        };
        catalog
            .retry_and_wait(owner, generation)
            .await
            .then_some(())
            .ok_or(SessionError::WorkerUnavailable)
    }

    /// Возвращает UUID канала и темы только для подтверждённого входа открытого профиля.
    pub fn resolve_workspace_topic_link(
        &self,
        owner: OwnerContext,
        generation: u64,
        url: String,
    ) -> Result<Option<MobileWorkspaceTopicLink>, SessionError> {
        let state = self.state.lock().unwrap();
        let state = state.as_ref().ok_or(SessionError::Closed)?;
        resolve_workspace_topic_link(
            &state.auth,
            &owner.into(),
            SessionGeneration(generation),
            &url,
        )
    }

    /// Подписывается на доступные папки и темы указанного входа.
    pub fn subscribe_to_folders(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Arc<MobileFolderSubscription>, SessionError> {
        let mut state = self.state.lock().unwrap();
        let state = state.as_mut().ok_or(SessionError::Closed)?;
        let runtime = state
            .runtime
            .as_ref()
            .ok_or(SessionError::WorkerUnavailable)?;
        let services = state
            .history
            .as_ref()
            .ok_or(SessionError::WorkerUnavailable)?;
        let subscription = Arc::new(MobileFolderSubscription::subscribe(
            &state.auth,
            services.folders.clone(),
            &runtime.catalog,
            owner.into(),
            SessionGeneration(generation),
        )?);
        state
            .folder_subscriptions
            .retain(|entry| entry.strong_count() > 0);
        state
            .folder_subscriptions
            .push(Arc::downgrade(&subscription));
        Ok(subscription)
    }

    /// Открывает историю личного чата текущего поколения. Core проверит доступ до показа строк.
    pub fn open_direct_history(
        &self,
        owner: OwnerContext,
        generation: u64,
        chat_id: String,
    ) -> Result<Arc<MobileHistorySubscription>, MobileHistoryError> {
        self.open_history(owner, generation, &chat_id, None, None)
    }

    /// Открывает личку упоминания только пока её тема совпадает с подтверждённым каталогом.
    pub fn open_direct_mention_history(
        &self,
        owner: OwnerContext,
        generation: u64,
        chat_id: String,
        expected_topic_id: String,
    ) -> Result<Arc<MobileHistorySubscription>, MobileHistoryError> {
        self.open_history(owner, generation, &chat_id, None, Some(&expected_topic_id))
    }

    /// Открывает историю точной темы видимого разговора. Core проверит доступ на сервере.
    pub fn open_topic_history(
        &self,
        owner: OwnerContext,
        generation: u64,
        stream_id: String,
        topic_id: String,
    ) -> Result<Arc<MobileHistorySubscription>, MobileHistoryError> {
        self.open_history(owner, generation, &stream_id, Some(&topic_id), None)
    }
}

#[uniffi::export]
impl MobileAuth {
    /// Загружает входящие указанного аккаунта и поколения.
    pub async fn load_mail_inbox(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<MobileMailInbox, MobileMailError> {
        let session = self.mail_session(owner, generation);
        self.run_mail(&session, {
            let session = session.clone();
            move |client| mail::load_inbox(client, session)
        })
        .await
    }

    /// Продолжает выборку входящих только с маркером того же профиля и поколения.
    pub async fn load_more_mail(
        &self,
        owner: OwnerContext,
        generation: u64,
        cursor: Arc<MobileMailCursor>,
    ) -> Result<MobileMailPage, MobileMailError> {
        let session = self.mail_session(owner, generation);
        cursor.scope.validate(&session)?;
        self.run_mail(&session, move |client| mail::load_more(client, cursor))
            .await
    }

    /// Открывает письмо из ранее полученной строки без изменения признака прочтения.
    pub async fn load_mail_message(
        &self,
        owner: OwnerContext,
        generation: u64,
        message: Arc<MobileMailMessageRef>,
    ) -> Result<MobileMailMessage, MobileMailError> {
        let session = self.mail_session(owner, generation);
        message.scope.validate(&session)?;
        self.run_mail(&session, move |client| mail::load_message(client, message))
            .await
    }
    /// Читает встроенное растровое вложение из подтверждённого письма.
    pub async fn load_mail_inline_image(
        &self,
        owner: OwnerContext,
        generation: u64,
        message: Arc<MobileMailMessageRef>,
        urn: String,
    ) -> Result<Vec<u8>, MobileMailError> {
        let session = self.mail_session(owner, generation);
        message.scope.validate(&session)?;
        self.run_mail(&session, move |client| {
            mail::load_inline_image(client, message, urn)
        })
        .await
    }
}

#[uniffi::export]
impl MobileAuth {
    /// Возвращает доступные для отправки ящики.
    pub async fn mail_senders(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<crate::MobileMailSender>, MobileMailError> {
        let session = self.mail_session(owner, generation);
        self.run_mail(&session, {
            let session = session.clone();
            move |client| async move {
                let boxes = client
                    .list_mailboxes(&session.owner, session.generation)
                    .await?;
                Ok(boxes
                    .into_iter()
                    .filter(|m| m.can_send())
                    .filter_map(|m| {
                        Some(crate::MobileMailSender {
                            id: m.id.to_string(),
                            address: m.address?,
                        })
                    })
                    .collect())
            }
        })
        .await
    }

    /// Сохраняет форму в выбранном ящике с проверкой прежней редакции.
    pub async fn save_mail_draft(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        id: String,
        fields: crate::MobileMailFields,
        expected: Option<crate::MobileMailFields>,
    ) -> Result<crate::MobileMailDraft, MobileMailError> {
        let session = self.mail_session(owner, generation);
        let mailbox = crate::mail_compose::id(&mailbox)?;
        let id = crate::mail_compose::id(&id)?;
        self.run_mail(&session, {
            let session = session.clone();
            move |client| crate::mail_compose::save(client, session, mailbox, id, fields, expected)
        })
        .await
    }

    /// Отправляет сохранённую редакцию с тем же UUID.
    pub async fn send_mail_draft(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        id: String,
        fields: crate::MobileMailFields,
    ) -> Result<(), MobileMailError> {
        let session = self.mail_session(owner, generation);
        let mailbox = crate::mail_compose::id(&mailbox)?;
        let id = crate::mail_compose::id(&id)?;
        let storage = self
            .cache_reset
            .as_ref()
            .and_then(|(_, storage)| storage.upgrade())
            .ok_or(MobileMailError::Unavailable)?;
        self.run_mail(&session, {
            let session = session.clone();
            move |client| async move {
                if storage
                    .mail_send_pending(&session.owner, mailbox, id)
                    .map_err(|_| MobileMailError::Unavailable)?
                {
                    return crate::mail_compose::check_send(client, session, mailbox, id, &storage).await;
                }
                crate::mail_compose::send(client, session, mailbox, id, fields, &storage).await
            }
        })
        .await
    }

    /// Проверяет незавершённую отправку перед открытием черновика.
    pub fn mail_send_pending(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        id: String,
    ) -> Result<bool, MobileMailError> {
        let session = self.mail_session(owner, generation);
        let mailbox = crate::mail_compose::id(&mailbox)?;
        let id = crate::mail_compose::id(&id)?;
        let storage = self
            .cache_reset
            .as_ref()
            .and_then(|(_, storage)| storage.upgrade())
            .ok_or(MobileMailError::Unavailable)?;
        self.with_mail_session(&session, |_| {
            storage.mail_send_pending(&session.owner, mailbox, id)
        })?
        .map_err(|_| MobileMailError::Unavailable)
    }

    /// Читает сохранённые черновики выбранного ящика.
    pub async fn mail_drafts(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        cursor: Option<Arc<crate::MobileDraftCursor>>,
    ) -> Result<crate::MobileDraftPage, MobileMailError> {
        let session = self.mail_session(owner, generation);
        let mailbox = crate::mail_compose::id(&mailbox)?;
        if let Some(cursor) = &cursor {
            cursor.validate(&session, mailbox)?;
        }
        self.run_mail(&session, {
            let session = session.clone();
            move |client| crate::mail_compose::drafts(client, session, mailbox, cursor)
        })
        .await
    }

    /// Проверяет письмо с ошибкой перед созданием новой копии.
    pub async fn failed_mail_copy(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        id: String,
    ) -> Result<crate::MobileMailFields, MobileMailError> {
        let session = self.mail_session(owner, generation);
        let mailbox = crate::mail_compose::id(&mailbox)?;
        let id = crate::mail_compose::id(&id)?;
        self.run_mail(&session, {
            let session = session.clone();
            move |client| crate::mail_compose::failed_copy(client, session, mailbox, id)
        })
        .await
    }

    /// Читает исходящие выбранного ящика.
    pub async fn mail_outgoing(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        cursor: Option<Arc<crate::MobileOutgoingCursor>>,
    ) -> Result<crate::MobileOutgoingPage, MobileMailError> {
        let session = self.mail_session(owner, generation);
        if let Some(cursor) = &cursor {
            cursor.validate(&session)?;
        }
        let mailbox = crate::mail_compose::id(&mailbox)?;
        self.run_mail(&session, {
            let session = session.clone();
            move |client| crate::mail_compose::outgoing(client, session, mailbox, cursor)
        })
        .await
    }
}

impl MobileAuth {
    /// Привязывает параметры интерфейса к экземпляру открытого профиля.
    fn mail_session(&self, owner: OwnerContext, generation: u64) -> MailSession {
        MailSession {
            owner: owner.into(),
            generation: SessionGeneration(generation),
            profile: Arc::clone(&self.mail_profile),
        }
    }

    /// Выполняет короткое действие только для того же подтверждённого входа открытого профиля.
    fn with_mail_session<T>(
        &self,
        session: &MailSession,
        action: impl FnOnce(&Auth) -> T,
    ) -> Result<T, MobileMailError> {
        let state = self.state.lock().unwrap();
        let state = state.as_ref().ok_or(MobileMailError::StaleSession)?;
        state
            .auth
            .with_confirmed_generation(&session.owner, session.generation, || action(&state.auth))
            .map_err(Into::into)
    }

    /// Запускает общий HTTPS-клиент в Rust и проверяет вход перед выдачей любого результата.
    async fn run_mail<T, F>(
        &self,
        session: &MailSession,
        operation: impl FnOnce(MailClient) -> F + Send + 'static,
    ) -> Result<T, MobileMailError>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, MobileMailError>>,
    {
        let auth = self.with_mail_session(session, Auth::clone)?;
        let shared_client = self.mail_client.clone();
        #[cfg(test)]
        let private_ca = self.mail_ca.clone();
        let result = on_worker(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| MobileMailError::Unavailable)?;
            runtime.block_on(async move {
                // Все вызовы используют одни блокировки команд, включая одновременные экраны.
                let client = {
                    let mut shared = shared_client.lock().unwrap();
                    if shared.closed {
                        return Err(MobileMailError::StaleSession);
                    }
                    if let Some(client) = shared.client.as_ref() {
                        client.clone()
                    } else {
                        #[cfg(test)]
                        let client = match private_ca {
                            Some(certificate) => MailClient::with_private_ca(auth, &certificate),
                            None => MailClient::new(auth),
                        }?;
                        #[cfg(not(test))]
                        let client = MailClient::new(auth)?;
                        shared.client = Some(client.clone());
                        client
                    }
                };
                operation(client).await
            })
        })
        .await
        .unwrap_or(Err(MobileMailError::Unavailable));
        self.with_mail_session(session, |_| result)?
    }

    /// Настраивает общий клиент на тестовый корневой сертификат.
    #[cfg(test)]
    pub(crate) fn with_mail_ca(auth: Auth, certificate: Vec<u8>) -> Self {
        let mut mobile = Self::with_auth(auth);
        mobile.mail_ca = Some(certificate);
        mobile
    }
}

#[uniffi::export]
impl MobileAuth {
    /// Возвращает доступные личные календари текущего входа.
    pub async fn writable_calendars(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<calendar::MobileWritableCalendar>, MobileCalendarError> {
        let session = self.calendar_session(owner, generation);
        let request = session.clone();
        self.run_calendar(&session, move |client| calendar::writable(client, request))
            .await
    }

    /// Читает UUID участников, которых можно пригласить в текущем проекте.
    pub async fn calendar_participants(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Vec<String>, MobileCalendarError> {
        let session = self.calendar_session(owner, generation);
        let request = session.clone();
        self.run_calendar(&session, move |client| async move {
            Ok(client
                .calendar_participants(&request.owner, request.generation)
                .await?
                .into_iter()
                .map(|id| id.to_string())
                .collect())
        })
        .await
    }

    /// Создаёт событие или сверяет предыдущую попытку с тем же UUID.
    pub async fn create_calendar_event(
        &self,
        owner: OwnerContext,
        generation: u64,
        id: String,
        calendar_id: String,
        title: String,
        start: String,
        end: String,
        retry: bool,
        participants: Vec<String>,
        can_edit: bool,
    ) -> Result<MobileCalendarEvent, MobileCalendarError> {
        let session = self.calendar_session(owner, generation);
        let request = session.clone();
        self.run_calendar(&session, move |client| {
            calendar::create(
                client,
                request,
                id,
                calendar_id,
                title,
                start,
                end,
                retry,
                participants,
                can_edit,
            )
        })
        .await
    }

    /// Изменяет событие по ссылке из текущего расписания.
    pub async fn update_calendar_event(
        &self,
        owner: OwnerContext,
        generation: u64,
        event: Arc<MobileCalendarEventRef>,
        expected: MobileCalendarEvent,
        title: String,
        start: String,
        end: String,
    ) -> Result<MobileCalendarEvent, MobileCalendarError> {
        let session = self.calendar_session(owner, generation);
        event.validate(&session)?;
        self.run_calendar(&session, move |client| {
            calendar::update(client, event, expected, title, start, end, None, false)
        })
        .await
    }

    /// Изменяет состав встречи после проверки ссылки текущего организатора.
    pub async fn update_calendar_participants(
        &self,
        owner: OwnerContext,
        generation: u64,
        event: Arc<MobileCalendarEventRef>,
        expected: MobileCalendarEvent,
        title: String,
        start: String,
        end: String,
        participants: Vec<String>,
        can_edit: bool,
    ) -> Result<MobileCalendarEvent, MobileCalendarError> {
        let session = self.calendar_session(owner, generation);
        event.validate(&session)?;
        self.run_calendar(&session, move |client| {
            calendar::update(
                client,
                event,
                expected,
                title,
                start,
                end,
                Some(participants),
                can_edit,
            )
        })
        .await
    }

    /// Читает расписание выбранного входа в полуоткрытом UTC окне.
    pub async fn load_calendar_day(
        &self,
        owner: OwnerContext,
        generation: u64,
        from: String,
        to: String,
    ) -> Result<Vec<MobileCalendarRow>, MobileCalendarError> {
        let session = self.calendar_session(owner, generation);
        let range = CalendarRange::new(from, to).map_err(|_| MobileCalendarError::InvalidRange)?;
        let request_session = session.clone();
        self.run_calendar(&session, move |client| {
            calendar::load_day(client, request_session, range)
        })
        .await
    }

    /// Читает карточку по ссылке из расписания этого экземпляра профиля.
    pub async fn load_calendar_event(
        &self,
        owner: OwnerContext,
        generation: u64,
        event: Arc<MobileCalendarEventRef>,
    ) -> Result<Option<MobileCalendarEvent>, MobileCalendarError> {
        let session = self.calendar_session(owner, generation);
        event.validate(&session)?;
        self.run_calendar(&session, move |client| calendar::load_event(client, event))
            .await
    }
}

impl MobileAuth {
    /// Привязывает чтение календаря к экземпляру профиля.
    fn calendar_session(&self, owner: OwnerContext, generation: u64) -> CalendarSession {
        CalendarSession {
            owner: owner.into(),
            generation: SessionGeneration(generation),
            profile: Arc::clone(&self.calendar_profile),
        }
    }

    /// Выполняет короткое действие под проверкой точного владельца и поколения входа.
    fn with_calendar_session<T>(
        &self,
        session: &CalendarSession,
        action: impl FnOnce(&Auth) -> T,
    ) -> Result<T, MobileCalendarError> {
        let state = self.state.lock().unwrap();
        let state = state.as_ref().ok_or(MobileCalendarError::StaleSession)?;
        state
            .auth
            .with_confirmed_generation(&session.owner, session.generation, || action(&state.auth))
            .map_err(Into::into)
    }

    /// Выдаёт результат сетевой операции только пока исходный вход и профиль открыты.
    async fn run_calendar<T, F>(
        &self,
        session: &CalendarSession,
        operation: impl FnOnce(CalendarClient) -> F + Send + 'static,
    ) -> Result<T, MobileCalendarError>
    where
        T: Send + 'static,
        F: Future<Output = Result<T, MobileCalendarError>>,
    {
        let auth = self.with_calendar_session(session, Auth::clone)?;
        #[cfg(test)]
        let private_ca = self.calendar_ca.clone();
        let result = on_worker(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|_| MobileCalendarError::Unavailable)?;
            runtime.block_on(async move {
                #[cfg(test)]
                let client = match private_ca {
                    Some(certificate) => CalendarClient::with_private_ca(auth, &certificate),
                    None => CalendarClient::new(auth),
                }?;
                #[cfg(not(test))]
                let client = CalendarClient::new(auth)?;
                operation(client).await
            })
        })
        .await
        .unwrap_or(Err(MobileCalendarError::Unavailable));
        self.with_calendar_session(session, |_| result)?
    }

    /// Настраивает общий клиент на тестовый корневой сертификат.
    #[cfg(test)]
    pub(crate) fn with_calendar_ca(auth: Auth, certificate: Vec<u8>) -> Self {
        let mut mobile = Self::with_auth(auth);
        mobile.calendar_ca = Some(certificate);
        mobile
    }
}

impl MobileAuth {
    /// Регистрирует окно истории, чтобы закрыть его вместе с профилем.
    fn open_history(
        &self,
        owner: OwnerContext,
        generation: u64,
        stream_id: &str,
        topic_id: Option<&str>,
        expected_direct_topic: Option<&str>,
    ) -> Result<Arc<MobileHistorySubscription>, MobileHistoryError> {
        let mut state = self.state.lock().unwrap();
        let state = state.as_mut().ok_or(MobileHistoryError::Closed)?;
        let services = state
            .history
            .clone()
            .ok_or(MobileHistoryError::WorkerUnavailable)?;
        let subscription = Arc::new(MobileHistorySubscription::open(
            &state.auth,
            services,
            owner.into(),
            SessionGeneration(generation),
            stream_id,
            topic_id,
            expected_direct_topic,
        )?);
        state
            .history_subscriptions
            .retain(|entry| entry.strong_count() > 0);
        state
            .history_subscriptions
            .push(Arc::downgrade(&subscription));
        Ok(subscription)
    }
}

#[uniffi::export]
impl MobileAuth {
    /// Передаёт Core разрешение и байты APNs для точного поколения входа.
    pub async fn reconcile_push_registration(
        &self,
        owner: OwnerContext,
        generation: u64,
        application_id: String,
        delivery: MobilePushDelivery,
    ) -> Result<MobilePushRegistrationStatus, MobilePushRegistrationError> {
        let auth = self.auth().ok_or(MobilePushRegistrationError::Closed)?;
        let push = self
            .push
            .clone()
            .ok_or(MobilePushRegistrationError::WorkerUnavailable)?;
        let delivery = delivery.try_into()?;
        on_push_worker(async move {
            push.reconcile(
                &auth,
                &owner.into(),
                SessionGeneration(generation),
                &application_id,
                delivery,
            )
            .await
            .map(Into::into)
            .map_err(Into::into)
        })
        .await
        .ok_or(MobilePushRegistrationError::WorkerUnavailable)?
    }

    /// Передаёт возврат приложения открытому профилю. Core сам проверяет актуальные сессии.
    pub fn wake_realtime(&self) -> Result<(), SessionError> {
        let auth = {
            let state = self.state.lock().unwrap();
            let profile = state.as_ref().ok_or(SessionError::Closed)?;
            profile
                .runtime
                .as_ref()
                .ok_or(SessionError::WorkerUnavailable)?
                .wake()?;
            profile.auth.clone()
        };
        self.retry_push_removals(auth);
        Ok(())
    }

    /// Будит поток профиля и запрашивает сверку каталога и истории выбранного входа.
    pub fn resume_messenger(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<(), SessionError> {
        let state = self.state.lock().unwrap();
        let profile = state.as_ref().ok_or(SessionError::Closed)?;
        let runtime = profile
            .runtime
            .as_ref()
            .ok_or(SessionError::WorkerUnavailable)?;
        let owner = owner.into();
        let generation = SessionGeneration(generation);
        for subscription in profile
            .history_subscriptions
            .iter()
            .filter_map(Weak::upgrade)
        {
            subscription.resume_for(&owner, generation);
        }
        runtime.wake()?;
        if !runtime.catalog.refresh(owner, generation) {
            return Err(SessionError::WorkerUnavailable);
        }
        let auth = profile.auth.clone();
        drop(state);
        self.retry_push_removals(auth);
        Ok(())
    }

    /// Запускает восстановление или его повтор. Итог каждого аккаунта публикуется в снимках.
    pub async fn restore(&self) -> Result<(), SessionError> {
        let auth = self.auth().ok_or(SessionError::Closed)?;
        let worker_auth = auth.clone();
        let push = self.push.clone();
        on_worker(move || {
            if let Some(push) = push {
                worker_auth.load_accounts()?;
                push.resume_displacements(&worker_auth);
            }
            block_on(bootstrap::restore_auth(&worker_auth))
        })
        .await
        .ok_or(SessionError::WorkerUnavailable)??;
        self.retry_push_removals(auth);
        Ok(())
    }

    /// Повторяет обновление указанной временно недоступной сессии в открытом профиле.
    pub async fn retry_session(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<(), SessionError> {
        let auth = self.auth().ok_or(SessionError::Closed)?;
        let worker_auth = auth.clone();
        on_worker(move || {
            block_on(worker_auth.retry_session(&owner.into(), SessionGeneration(generation)))
        })
        .await
        .ok_or(SessionError::WorkerUnavailable)??;
        self.retry_push_removals(auth);
        Ok(())
    }

    /// Завершает указанное поколение. При LogoutPending повторите со свежим снимком SigningOut.
    pub async fn logout(&self, owner: OwnerContext, generation: u64) -> Result<(), SessionError> {
        let owner: workspace_core::context::OwnerContext = owner.into();
        let generation = SessionGeneration(generation);
        let state = self.state.clone();
        let push = self.push.clone();
        if let Some(push) = push {
            let auth = self.auth().ok_or(SessionError::Closed)?;
            return on_push_worker(async move {
                // Регистрация и снятие проходят под одной блокировкой Core. Мьютекс профиля
                // берём только после сети, чтобы пользователь мог работать с другими входами.
                let result = push.logout(&auth, &owner, generation).await;
                if !matches!(
                    result,
                    Err(workspace_core::auth::AuthError::SessionUnavailable)
                ) {
                    let profile = state.lock().unwrap();
                    if let Some(history) = profile
                        .as_ref()
                        .and_then(|profile| profile.history.as_ref())
                    {
                        clear_encryption_selection(history, &owner, generation);
                    }
                }
                result.map_err(Into::into)
            })
            .await
            .ok_or(SessionError::WorkerUnavailable)?;
        }
        on_worker(move || {
            // Выбор нового входа и выход используют одну блокировку профиля.
            let state = state.lock().unwrap();
            let profile = state.as_ref().ok_or(SessionError::Closed)?;
            if let Some(history) = &profile.history {
                // Проверяем вход под блокировкой Auth и отзываем только его выбор.
                // При повторе SigningOut прежняя активация уже отозвана.
                let _ = profile
                    .auth
                    .with_confirmed_generation(&owner, generation, || {
                        clear_encryption_selection(history, &owner, generation);
                    });
            }
            profile
                .auth
                .logout_generation(&owner, generation)
                .map_err(Into::into)
        })
        .await
        .ok_or(SessionError::WorkerUnavailable)?
    }

    /// Останавливает профиль и очищает только восстанавливаемые данные после закрытия базы.
    pub async fn clear_cache(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<(), SessionError> {
        let owner: CoreOwnerContext = owner.into();
        self.auth()
            .ok_or(SessionError::Closed)?
            .with_confirmed_generation(&owner, SessionGeneration(generation), || ())?;
        let (path, storage) = self.cache_reset.clone().ok_or(SessionError::Storage)?;
        self.close();
        on_worker(move || {
            // Незавершённые команды могут ещё держать синхронизацию и её базу.
            for _ in 0..300 {
                if storage.upgrade().is_none() {
                    let db = workspace_core::storage::Storage::open(path)
                        .map_err(|_| SessionError::Storage)?;
                    return db
                        .clear_owner_messenger_cache(&owner)
                        .map_err(|_| SessionError::Storage);
                }
                thread::sleep(std::time::Duration::from_millis(100));
            }
            Err(SessionError::WorkerUnavailable)
        })
        .await
        .ok_or(SessionError::WorkerUnavailable)?
    }

    /// Закрывает подписки и отклоняет новые команды. Уже начатые операции завершаются в Auth.
    pub fn close(&self) {
        let state = {
            let mut state = self.state.lock().unwrap();
            if let Some(push) = &self.push {
                push.close();
            }
            state.take()
        };
        {
            let mut cache = self.mail_client.lock().unwrap();
            cache.closed = true;
            cache.client.take();
        }
        if let Some(state) = state {
            for subscription in state
                .mail_subscriptions
                .into_iter()
                .filter_map(|entry| entry.upgrade())
            {
                subscription.close();
            }
            if let Some(history) = &state.history {
                history.encryption.select_session(None);
            }
            for subscription in state
                .history_subscriptions
                .into_iter()
                .filter_map(|entry| entry.upgrade())
            {
                subscription.close();
            }
            for subscription in state
                .chat_subscriptions
                .into_iter()
                .filter_map(|entry| entry.upgrade())
            {
                subscription.close();
            }
            for subscription in state
                .folder_subscriptions
                .into_iter()
                .filter_map(|entry| entry.upgrade())
            {
                subscription.close();
            }
            if let Some(worker) = state.runtime {
                worker.close();
            }
            for subscription in state
                .subscriptions
                .into_iter()
                .filter_map(|entry| entry.upgrade())
            {
                subscription.close();
            }
        }
    }
}

/// Сбрасывает выбор только если подсистема шифрования ещё работает со старым входом.
fn clear_encryption_selection(
    history: &HistoryServices,
    owner: &CoreOwnerContext,
    generation: SessionGeneration,
) {
    if history
        .encryption
        .current_activation()
        .is_some_and(|activation| {
            let session = activation.session();
            &session.owner == owner && session.generation == generation
        })
    {
        history.encryption.select_session(None);
    }
}

impl Drop for MobileAuth {
    /// Освобождает подписки, если оболочка отпустила объект без явного закрытия.
    fn drop(&mut self) {
        self.close();
    }
}

/// Данные и службы, открытые для рабочего профиля iOS.
struct SystemProfile {
    auth: Auth,                                     // Общий владелец сессий.
    runtime: ProfileRuntime,                        // Фоновые задачи профиля.
    history: HistoryServices,                       // Синхронизация и чтение истории.
    storage: Arc<workspace_core::storage::Storage>, // База для проверки закрытия при сбросе кэша.
    push: Arc<PushRegistration>,                    // Сверка APNs этого профиля.
}

/// Подключает записи аккаунтов и Keychain к общему Auth для iOS.
#[cfg(target_os = "ios")]
fn open_system_profile(
    application_support_path: &str,
    caches_path: &str,
) -> Result<SystemProfile, SessionError> {
    use std::path::Path;
    use workspace_core::{
        auth::JsonAccountStore,
        iam_http::WorkspaceIamHttp,
        messenger::MessengerSource,
        runtime::Runtime,
        storage::{Storage, media::MediaCachePolicy},
        sync::Sync as CoreSync,
    };

    use crate::history::preview_directory::{PreviewDirectory, private_cache_child};

    let support = Path::new(application_support_path);
    let caches = Path::new(caches_path);
    if !support.is_absolute() || !caches.is_absolute() {
        return Err(SessionError::Storage);
    }
    let profile = support.join("Workspace");
    std::fs::create_dir_all(caches).map_err(|_| SessionError::Storage)?;
    let caches = caches.canonicalize().map_err(|_| SessionError::Storage)?;
    let profile_cache =
        private_cache_child(&caches, "Workspace").map_err(|_| SessionError::Storage)?;
    let previews = PreviewDirectory::open(&profile_cache).map_err(|_| SessionError::Storage)?;
    let media = private_cache_child(&profile_cache, "messenger-media")
        .map_err(|_| SessionError::Storage)?;
    let accounts = JsonAccountStore::open(&profile).map_err(|_| SessionError::Storage)?;
    let storage =
        Storage::open(profile.join("messenger.sqlite3")).map_err(|_| SessionError::Storage)?;
    let device_id = crate::chat_keys::device_id(&profile).map_err(|_| SessionError::Storage)?;
    let encryption = Arc::new(
        workspace_core::messenger::encryption::MessageEncryption::new(Arc::new(
            crate::chat_keys::keychain(),
        )),
    );
    let source = MessengerSource::new()
        .map_err(|_| SessionError::WorkerUnavailable)?
        .with_chat_encryption(encryption.clone(), device_id);
    let auth = Auth::new(
        Arc::new(WorkspaceIamHttp::new()),
        Arc::new(accounts),
        Arc::new(crate::keychain::IosKeychain::auth()),
    );
    let push = Arc::new(
        PushRegistration::new(Arc::new(crate::keychain::IosKeychain::push()))
            .map_err(|_| SessionError::WorkerUnavailable)?,
    );
    let storage = Arc::new(storage);
    let source = Arc::new(source);
    let sync = Arc::new(
        CoreSync::with_media_cache(
            auth.clone(),
            Arc::clone(&storage),
            media,
            MediaCachePolicy::default(),
        )
        .map_err(|_| SessionError::Storage)?,
    );
    let realtime = Runtime::new(sync.clone(), vec![source.clone()])
        .map_err(|_| SessionError::WorkerUnavailable)?;
    let folders = source.folders(Arc::clone(&storage));
    let runtime = ProfileRuntime::start(
        auth.clone(),
        source.catalog(Arc::clone(&storage)),
        realtime,
        Some((source.clone(), sync.clone(), encryption.clone())),
    )?;
    let read_executor = Some(runtime.executor.clone());
    Ok(SystemProfile {
        auth,
        runtime,
        history: HistoryServices {
            read_executor,
            encryption,
            device_id,
            previews: Some(Arc::new(previews)),
            source,
            sync,
            folders,
        },
        storage,
        push,
    })
}

/// На хосте генерации Swift нет системного профиля iOS.
#[cfg(not(target_os = "ios"))]
fn open_system_profile(_: &str, _: &str) -> Result<SystemProfile, SessionError> {
    Err(SessionError::Storage)
}

/// Отправляет операцию в поток Rust, не зависящий от среды исполнения вызывающей задачи.
pub(crate) async fn on_worker<T: Send + 'static>(
    operation: impl FnOnce() -> T + Send + 'static,
) -> Option<T> {
    let (send, receive) = oneshot::channel();
    thread::Builder::new()
        .name("mobile-auth".into())
        .spawn(move || {
            let _ = send.send(operation());
        })
        .ok()?;
    receive.await.ok()
}

#[cfg(test)]
#[path = "push_registration/tests.rs"]
mod push_tests;

#[uniffi::export]
impl MobileAuth {
    /// Возвращает каталог физических папок и подключений.
    pub async fn mail_catalog(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<crate::MobileMailCatalog, MobileMailError> {
        let session = self.mail_session(owner, generation);
        self.run_mail(&session, {
            let session = session.clone();
            move |client| async move {
                let mailboxes = client
                    .list_mailboxes(&session.owner, session.generation)
                    .await?;
                let folders = client
                    .list_folders(&session.owner, session.generation)
                    .await?;
                let initial_folder = mail::select_inbox(&mailboxes, &folders)
                    .or_else(|| folders.first())
                    .map(|folder| folder.id.to_string());
                Ok(crate::MobileMailCatalog {
                    mailboxes: mailboxes.into_iter().map(Into::into).collect(),
                    folders: folders.into_iter().map(Into::into).collect(),
                    initial_folder,
                })
            }
        })
        .await
    }
    /// Читает физическую папку с выбранным фильтром.
    pub async fn load_mail_folder(
        &self,
        owner: OwnerContext,
        generation: u64,
        folder: String,
        filter: crate::MobileMailFilter,
    ) -> Result<crate::MobileMailPage, MobileMailError> {
        let session = self.mail_session(owner, generation);
        let id = crate::mail_compose::id(&folder)?;
        self.run_mail(&session, {
            let session = session.clone();
            move |client| crate::mail_extended::folder(client, session, id, filter)
        })
        .await
    }
    /// Читает весь ящик с выбранным фильтром.
    pub async fn load_mail_mailbox(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        filter: crate::MobileMailFilter,
    ) -> Result<crate::MobileMailPage, MobileMailError> {
        let session = self.mail_session(owner, generation);
        let id = crate::mail_compose::id(&mailbox)?;
        self.run_mail(&session, {
            let session = session.clone();
            move |client| crate::mail_extended::mailbox(client, session, id, filter)
        })
        .await
    }
    /// Изменяет письмо из подтверждённой строки.
    pub async fn change_mail_message(
        &self,
        owner: OwnerContext,
        generation: u64,
        message: Arc<MobileMailMessageRef>,
        action: crate::MobileMailAction,
        destination: Option<String>,
    ) -> Result<(), MobileMailError> {
        let session = self.mail_session(owner, generation);
        message.scope.validate(&session)?;
        self.run_mail(&session, move |client| {
            crate::mail_extended::change(client, message, action, destination)
        })
        .await
    }
    /// Удаляет письмо навсегда только из его текущей корзины.
    pub async fn delete_trashed_mail_message(
        &self,
        owner: OwnerContext,
        generation: u64,
        message: Arc<MobileMailMessageRef>,
    ) -> Result<(), MobileMailError> {
        let session = self.mail_session(owner, generation);
        message.scope.validate(&session)?;
        self.run_mail(&session, move |client| async move {
            let s = &message.scope;
            client
                .delete_trashed_message(
                    &s.session.owner,
                    s.session.generation,
                    message.id,
                    s.folder,
                )
                .await?;
            Ok(())
        })
        .await
    }
    /// Создаёт пользовательскую папку с UUID попытки.
    pub async fn create_mail_folder(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        name: String,
    ) -> Result<(), MobileMailError> {
        let session = self.mail_session(owner, generation);
        let mailbox = if mailbox.is_empty() {
            None
        } else {
            Some(crate::mail_compose::id(&mailbox)?)
        };
        self.run_mail(&session, {
            let session = session.clone();
            move |client| async move {
                let request = workspace_core::mail::CreateFolder {
                    id: uuid::Uuid::new_v4(),
                    mailbox_id: mailbox,
                    name,
                };
                client
                    .create_folder(&session.owner, session.generation, &request)
                    .await?;
                Ok(())
            }
        })
        .await
    }
    /// Подключает IMAP/SMTP с проверкой результата в Core.
    pub async fn connect_mail_mailbox(
        &self,
        owner: OwnerContext,
        generation: u64,
        connection: crate::MobileMailboxConnection,
    ) -> Result<(), MobileMailError> {
        let session = self.mail_session(owner, generation);
        let request = workspace_core::mail::ConnectMailbox {
            id: crate::mail_compose::id(&connection.id)?,
            email: connection.email,
            username: connection.username,
            password: connection.password,
            imap: connection.imap.into(),
            smtp: connection.smtp.into(),
        };
        self.run_mail(&session, {
            let session = session.clone();
            move |client| async move {
                client
                    .connect_mailbox(&session.owner, session.generation, &request)
                    .await?;
                Ok(())
            }
        })
        .await
    }
    /// Скачивает подтверждённое вложение выбранного письма.
    pub async fn download_mail_attachment(
        &self,
        owner: OwnerContext,
        generation: u64,
        message: Arc<MobileMailMessageRef>,
        urn: String,
    ) -> Result<Vec<u8>, MobileMailError> {
        let session = self.mail_session(owner, generation);
        message.scope.validate(&session)?;
        self.run_mail(&session, move |client| {
            crate::mail_extended::download(client, message, urn)
        })
        .await
    }
}

#[uniffi::export]
impl MobileAuth {
    /// Открывает полную редакцию выбранного черновика.
    pub async fn load_mail_draft(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        id: String,
    ) -> Result<crate::mail_compose::MobileMailComposeDraft, MobileMailError> {
        let session = self.mail_session(owner, generation);
        let mailbox = crate::mail_compose::id(&mailbox)?;
        let id = crate::mail_compose::id(&id)?;
        self.run_mail(&session, {
            let session = session.clone();
            move |client| async move {
                Ok(
                    crate::mail_compose::load_full(&client, &session, mailbox, id)
                        .await?
                        .into(),
                )
            }
        })
        .await
    }
    /// Сохраняет полную форму письма.
    pub async fn save_mail_compose_draft(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        id: String,
        fields: crate::mail_compose::MobileMailComposeFields,
        expected: Option<crate::mail_compose::MobileMailComposeFields>,
    ) -> Result<crate::mail_compose::MobileMailComposeDraft, MobileMailError> {
        let session = self.mail_session(owner, generation);
        let mailbox = crate::mail_compose::id(&mailbox)?;
        let id = crate::mail_compose::id(&id)?;
        self.run_mail(&session, {
            let session = session.clone();
            move |client| {
                crate::mail_compose::save_full(client, session, mailbox, id, fields, expected)
            }
        })
        .await
    }
    /// Отправляет подтверждённую полную редакцию без повторной отправки при неизвестном исходе.
    pub async fn send_mail_compose_draft(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        id: String,
        fields: crate::mail_compose::MobileMailComposeFields,
    ) -> Result<(), MobileMailError> {
        let session = self.mail_session(owner, generation);
        let mailbox = crate::mail_compose::id(&mailbox)?;
        let id = crate::mail_compose::id(&id)?;
        let storage = self
            .cache_reset
            .as_ref()
            .and_then(|(_, s)| s.upgrade())
            .ok_or(MobileMailError::Unavailable)?;
        self.run_mail(&session, {
            let session = session.clone();
            move |client| async move {
                if storage
                    .mail_send_pending(&session.owner, mailbox, id)
                    .map_err(|_| MobileMailError::Unavailable)?
                {
                    return crate::mail_compose::check_send(client, session, mailbox, id, &storage).await;
                }
                let current = match crate::mail_compose::load_full(&client, &session, mailbox, id)
                    .await
                {
                    Ok(current) => current,
                    Err(MobileMailError::NotFound) => {
                        return crate::mail_compose::check_send(client, session, mailbox, id, &storage).await;
                    }
                    Err(error) => return Err(error),
                };
                crate::mail_compose::verify_revision(&fields, &current)?;
                let fields =
                    crate::mail_compose::restore_body(fields.full_fields()?, &current.fields);
                client
                    .send_draft_guarded(
                        &session.owner,
                        session.generation,
                        id,
                        &fields,
                        &storage,
                        mailbox,
                    )
                    .await?;
                Ok(())
            }
        })
        .await
    }
    /// Удаляет черновик после сверки его редакции.
    pub async fn delete_mail_draft(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        id: String,
        expected: crate::mail_compose::MobileMailComposeFields,
    ) -> Result<(), MobileMailError> {
        let session = self.mail_session(owner, generation);
        let mailbox = crate::mail_compose::id(&mailbox)?;
        let id = crate::mail_compose::id(&id)?;
        self.run_mail(&session, {
            let session = session.clone();
            move |client| async move {
                let current =
                    crate::mail_compose::load_full(&client, &session, mailbox, id).await?;
                crate::mail_compose::verify_revision(&expected, &current)?;
                client
                    .delete_draft_guarded(
                        &session.owner,
                        session.generation,
                        id,
                        mailbox,
                        &current.fields,
                    )
                    .await?;
                Ok(())
            }
        })
        .await
    }
    /// Готовит ответ из проверенного письма.
    pub async fn reply_mail_fields(
        &self,
        owner: OwnerContext,
        generation: u64,
        message: Arc<MobileMailMessageRef>,
        mailbox: String,
        mode: crate::mail_compose::MobileMailReplyMode,
    ) -> Result<crate::mail_compose::MobileMailComposeFields, MobileMailError> {
        let session = self.mail_session(owner, generation);
        message.scope.validate(&session)?;
        let mailbox = crate::mail_compose::id(&mailbox)?;
        self.run_mail(&session, move |client| {
            crate::mail_compose::reply(client, message, mailbox, mode)
        })
        .await
    }
    /// Загружает файл с доступом владельца.
    pub async fn upload_mail_attachment(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        name: String,
        bytes: Vec<u8>,
    ) -> Result<String, MobileMailError> {
        let session = self.mail_session(owner, generation);
        let mailbox = crate::mail_compose::id(&mailbox)?;
        self.run_mail(&session, {
            let session = session.clone();
            move |client| async move {
                let boxes = client
                    .list_mailboxes(&session.owner, session.generation)
                    .await?;
                if !boxes.iter().any(|m| m.id == mailbox && m.can_send()) {
                    return Err(MobileMailError::Denied);
                }
                Ok(client
                    .upload_attachment(&session.owner, session.generation, name, bytes)
                    .await?
                    .urn)
            }
        })
        .await
    }
}

#[uniffi::export]
impl MobileAuth {
    /// Читает страницу полных черновиков выбранного ящика.
    pub async fn mail_compose_drafts(
        &self,
        owner: OwnerContext,
        generation: u64,
        mailbox: String,
        cursor: Option<Arc<crate::MobileDraftCursor>>,
    ) -> Result<crate::mail_compose::MobileComposeDraftPage, MobileMailError> {
        let session = self.mail_session(owner, generation);
        let mailbox = crate::mail_compose::id(&mailbox)?;
        if let Some(cursor) = &cursor {
            cursor.validate(&session, mailbox)?;
        }
        self.run_mail(&session, {
            let session = session.clone();
            move |client| crate::mail_compose::full_drafts(client, session, mailbox, cursor)
        })
        .await
    }
}

#[uniffi::export]
impl MobileAuth {
    /// Подключает экран к существующему журналу почты этого профиля.
    pub fn subscribe_mail(
        &self,
        owner: OwnerContext,
        generation: u64,
    ) -> Result<Arc<crate::MobileMailSubscription>, MobileMailError> {
        let session = self.mail_session(owner, generation);
        let mut state = self.state.lock().unwrap();
        let state = state.as_mut().ok_or(MobileMailError::StaleSession)?;
        state
            .auth
            .with_confirmed_generation(&session.owner, session.generation, || ())
            .map_err(MobileMailError::from)?;
        let services = state.history.as_ref().ok_or(MobileMailError::Unavailable)?;
        let (stop, _) = tokio::sync::watch::channel(false);
        let subscription = Arc::new(crate::MobileMailSubscription::new(
            state.auth.clone(),
            session,
            services.sync.subscribe(),
            stop,
        ));
        state
            .mail_subscriptions
            .retain(|entry| entry.strong_count() > 0);
        state.mail_subscriptions.push(Arc::downgrade(&subscription));
        Ok(subscription)
    }
}

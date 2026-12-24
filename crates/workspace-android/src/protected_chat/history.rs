//! Передаёт доступные обычные тела защищённой истории и отправляет их через очередь Core.

use std::{
    collections::HashSet,
    sync::{Arc, Weak},
};

use tokio::sync::{Mutex, broadcast, watch};
use uuid::Uuid;
use workspace_core::{
    messenger::{
        encrypted_send::{EncryptedMessageError, EncryptedSendTarget},
        encryption::{
            DecryptionError, EncryptionActivation, EncryptionError, KeyChange, MessageEncryption,
            key_exchange::{KeyExchange, KeyExchangeError},
        },
        send::{DirectSendError, SendError},
    },
    storage::{DeliveryStatus, HistoryEdge, HistoryScope, MessageBody, PreparedSendBody},
    sync::SyncUpdate,
};

use super::ProtectedChatActivation;
use crate::{
    chat_conversation::ChatMessageDelivery,
    profile::ProfileServices,
    sections::{SectionReadError, SectionWriteError, parse_resource},
};

/// Возможность показать содержимое одной строки на выбранном устройстве.
#[derive(Clone, Copy, uniffi::Enum)]
pub enum ProtectedMessageState {
    Visible,     // Core подтвердил открытый текст.
    Locked,      // Точное поколение ключа ещё не доступно.
    Unavailable, // Хранилище или конверт не прошли проверку.
}

/// Возможность отправить защищённый текст в текущем разговоре.
#[derive(Clone, Copy, uniffi::Enum)]
pub enum ProtectedComposerState {
    Available,   // Режим, тема и ключ подтверждены Core.
    Locked,      // Устройство не получило текущий ключ.
    Unavailable, // Право или назначение сейчас не подтверждены.
}

/// Различает блокировку отправки и отзыв доступа к самому разговору.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error, uniffi::Error)]
pub enum ProtectedChatSendError {
    #[error("the current protected send key is missing")]
    MissingCurrentKey, // Текущий ключ можно запросить, ранее открытая история остаётся доступной.
    #[error("Workspace session is stale")]
    StaleSession, // Профиль или нужное поколение уже недоступны.
    #[error("Workspace denied access to the conversation")]
    Denied, // История или исходная область больше не подтверждены.
    #[error("the protected composer is unavailable")]
    Unavailable, // Системное хранилище или сеть не подтвердили отправку.
    #[error("invalid protected message text")]
    InvalidInput, // Текст не соответствует форме отправки.
    #[error("the protected send destination changed")]
    Conflict, // Тема изменилась, композер нужно сверить снова.
    #[error("the protected write outcome is unknown")]
    UnknownOutcome, // Перед повтором нужно сверить исходящее сообщение.
}

/// Нативная строка защищённой истории или её исходящей очереди.
#[derive(uniffi::Record)]
pub struct ProtectedChatRow {
    pub id: String,                    // Публичный UUID размещения.
    pub body: Option<String>, // Подтверждённый текст для показа. None оставляет закрытую строку.
    pub state: ProtectedMessageState, // Результат проверки ровно этого тела.
    pub own: bool,            // Строка принадлежит выбранному пользователю.
    pub sent_at: Option<String>, // Серверное время, если строка подтверждена сервером.
    pub delivery: ChatMessageDelivery, // Статус истории или устойчивой очереди.
}

/// Снимок открытой области без данных локального хранилища ключей.
#[derive(uniffi::Record)]
pub struct ProtectedChatSnapshot {
    pub rows: Vec<ProtectedChatRow>, // Доступные строки от старых к новым.
    pub has_older: bool,             // Core подтвердил существование предыдущей страницы.
    pub composer: ProtectedComposerState, // Текущий доступ к защищённому вводу.
}

/// Действующая цель ввода либо понятная причина отсутствия композера.
enum Composer {
    Ready(EncryptedSendTarget), // Точная цель, видимая при открытии редактора.
    Locked,                     // Текущий ключ ещё не доступен.
    Unavailable,                // Сеть или право не подтвердили назначение.
}

/// Последнее авторизованное окно и связанная цель композера.
struct ProtectedWindow {
    id: i64,            // Идентификатор сохранённого окна Core.
    composer: Composer, // Возможность отправки на момент последней сверки.
}

/// Каналы событий исходного показа. Снимки открытого текста здесь не сохраняются.
struct ProtectedReader {
    first: bool, // Первый вызов передаёт снимок без ожидания события.
    updates: broadcast::Receiver<SyncUpdate>, // Изменения истории и очереди Core.
    keys: broadcast::Receiver<KeyChange>, // Получение или отзыв ключа.
    selection: watch::Receiver<()>, // Выбор аккаунта отозвал или заменил активацию.
    changed: watch::Receiver<u64>, // Явная догрузка или повтор проверки.
}

/// Открытая защищённая история с отдельным отзывом доступа экрана.
#[derive(uniffi::Object)]
pub struct ProtectedChatConversation {
    profile: Weak<ProfileServices>, // Профиль не удерживается после закрытия приложения.
    activation: EncryptionActivation, // Точный показ владельца и устройства.
    scope: HistoryScope,            // Подтверждённая область чтения и отправки.
    window: Arc<Mutex<ProtectedWindow>>, // Сериализует смену окна и проверку цели.
    reader: Mutex<ProtectedReader>, // Разрешает только одного ожидающего читателя.
    closed: watch::Sender<bool>,    // Отзывает открытый экран и будит его читателя.
    changed: watch::Sender<u64>,    // Сообщает о локальном обновлении окна.
}

#[uniffi::export(async_runtime = "tokio")]
impl ProtectedChatActivation {
    /// Открывает только подтверждённый защищённый разговор текущего показа.
    pub async fn open_protected_chat_conversation(
        &self,
        stream_id: String,
        topic_id: Option<String>,
    ) -> Result<Arc<ProtectedChatConversation>, SectionReadError> {
        let services = self
            .profile
            .upgrade()
            .ok_or(SectionReadError::StaleSession)?;
        verify_activation(&services, &self.activation)?;
        let session = self.activation.session();
        let scope = HistoryScope {
            stream_id: parse_resource(&stream_id)?,
            topic_id: topic_id.as_deref().map(parse_resource).transpose()?,
        };
        verify_mode(&services, &self.activation, scope)?;
        let engine = &services
            .encryption
            .ready()
            .ok_or(SectionReadError::Denied)?
            .engine;
        let (changed, local) = watch::channel(0);
        let reader = ProtectedReader {
            first: true,
            updates: services.sync.subscribe(),
            keys: engine.subscribe(),
            selection: engine.observe_selection(),
            changed: local,
        };
        let opening = services
            .source
            .open_latest_history(&services.sync, &session.owner, session.generation, scope)
            .await?;
        let window = opening.refresh().await?;
        let composer = resolve_composer(&services, &self.activation, scope).await;
        verify_activation(&services, &self.activation)?;
        Ok(Arc::new(ProtectedChatConversation {
            profile: self.profile.clone(),
            activation: self.activation.clone(),
            scope,
            window: Arc::new(Mutex::new(ProtectedWindow {
                id: window.id,
                composer,
            })),
            reader: Mutex::new(reader),
            closed: watch::channel(false).0,
            changed,
        }))
    }
}

#[uniffi::export(async_runtime = "tokio")]
impl ProtectedChatConversation {
    /// Передаёт следующий снимок. После закрытия или отзыва прежнее состояние недействительно.
    pub async fn next(&self) -> Result<Option<ProtectedChatSnapshot>, SectionReadError> {
        let mut closed = self.closed.subscribe();
        let mut reader = self.reader.lock().await;
        if *closed.borrow() {
            return Ok(None);
        }
        if !reader.first {
            let session = self.activation.session();
            let ProtectedReader {
                updates,
                keys,
                selection,
                changed,
                ..
            } = &mut *reader;
            loop {
                tokio::select! {
                    biased;
                    _ = closed.changed() => return Ok(None),
                    _ = selection.changed() => return Err(SectionReadError::StaleSession),
                    _ = changed.changed() => break,
                    event = keys.recv() => match event {
                        Ok(event) if event.activation == self.activation && event.stream_id == self.scope.stream_id => {
                            if !event.available {
                                self.stop();
                                return Err(SectionReadError::StaleSession);
                            }
                            self.refresh_composer_later()?;
                            break;
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => {
                            self.stop();
                            return Err(SectionReadError::StaleSession);
                        }
                        Err(broadcast::error::RecvError::Closed) => return Ok(None),
                        _ => {}
                    },
                    event = updates.recv() => match event {
                        Ok(event) if event.context == session.owner && event.generation == session.generation => break,
                        Err(broadcast::error::RecvError::Lagged(_)) => break,
                        Err(broadcast::error::RecvError::Closed) => return Ok(None),
                        _ => {}
                    },
                }
            }
        }
        reader.first = false;
        let services = self.services()?;
        let (window_id, composer) = {
            let window = self.window.lock().await;
            let composer = match window.composer {
                Composer::Ready(_) => ProtectedComposerState::Available,
                Composer::Locked => ProtectedComposerState::Locked,
                Composer::Unavailable => ProtectedComposerState::Unavailable,
            };
            (window.id, composer)
        };
        let activation = self.activation.clone();
        let scope = self.scope;
        let snapshot = tokio::task::spawn_blocking(move || {
            snapshot(&services, &activation, scope, window_id, composer)
        })
        .await
        .map_err(|_| SectionReadError::Unavailable)??;
        self.services()?;
        Ok(Some(snapshot))
    }

    /// Загружает предыдущую страницу в ту же подтверждённую область.
    pub async fn load_older(&self) -> Result<(), SectionReadError> {
        let services = self.services()?;
        let session = self.activation.session();
        let mut window = self.window.lock().await;
        let updated = services
            .source
            .load_older_history_rechecking_marker(
                &services.sync,
                &session.owner,
                session.generation,
                self.scope,
                window.id,
            )
            .await?;
        self.services()?;
        window.id = updated.id;
        self.changed
            .send_modify(|value| *value = value.wrapping_add(1));
        Ok(())
    }

    /// Перечитывает защищённую область и заново подтверждает возможность отправки.
    pub async fn refresh(&self) -> Result<(), SectionReadError> {
        let services = self.services()?;
        let session = self.activation.session();
        let mut window = self.window.lock().await;
        let updated = services
            .source
            .refresh_history_newer(
                &services.sync,
                &session.owner,
                session.generation,
                self.scope,
                window.id,
            )
            .await?;
        let composer = resolve_composer(&services, &self.activation, self.scope).await;
        self.services()?;
        window.id = updated.id;
        window.composer = composer;
        self.changed
            .send_modify(|value| *value = value.wrapping_add(1));
        Ok(())
    }

    /// Ставит одно защищённое сообщение в очередь в пределах действующего композера.
    pub async fn send_text(&self, text: String) -> Result<String, ProtectedChatSendError> {
        let services = self.services().map_err(SectionWriteError::from)?;
        let mut window = self.window.lock().await;
        let target = match window.composer {
            Composer::Ready(target) => target,
            Composer::Locked => return Err(ProtectedChatSendError::MissingCurrentKey),
            Composer::Unavailable => return Err(ProtectedChatSendError::Unavailable),
        };
        let accepted = services
            .source
            .prepare_encrypted_send_to_expected_checked(
                &services.sync,
                &self.activation,
                self.scope,
                target.topic_id,
                text,
                || {
                    let profile_closed = services.media_closed.borrow();
                    let route_closed = self.closed.borrow();
                    (!*profile_closed && !*route_closed).then_some((profile_closed, route_closed))
                },
            )
            .await;
        let accepted = match accepted {
            Err(EncryptedMessageError::Key(EncryptionError::MissingKey)) => {
                window.composer = Composer::Locked;
                self.changed
                    .send_modify(|value| *value = value.wrapping_add(1));
                return Err(ProtectedChatSendError::MissingCurrentKey);
            }
            result => result.map_err(ProtectedChatSendError::from)?,
        };
        Ok(accepted.public_id.to_string())
    }

    /// Запрашивает текущий ключ для выбранного устройства после явного действия пользователя.
    pub async fn request_current_key(&self) -> Result<(), SectionWriteError> {
        let services = self.services()?;
        let encryption = services
            .encryption
            .ready()
            .ok_or(SectionWriteError::Denied)?;
        let exchange = KeyExchange::new(
            services.source.clone(),
            services.sync.clone(),
            encryption.engine.clone(),
        );
        let mut closed = self.closed.subscribe();
        tokio::select! {
            biased;
            _ = closed.wait_for(|closed| *closed) => return Err(SectionWriteError::StaleSession),
            result = exchange.request_current_key(&self.activation, self.scope, "Workspace Android") => {
                result.map_err(|error| match error {
                    KeyExchangeError::Auth(error) => SectionWriteError::from(error),
                    KeyExchangeError::Stale => SectionWriteError::StaleSession,
                    KeyExchangeError::Forbidden | KeyExchangeError::Send(SendError::Rejected(401 | 403)) => SectionWriteError::Denied,
                    KeyExchangeError::Send(SendError::Unknown) => SectionWriteError::UnknownOutcome,
                    KeyExchangeError::DispatchBusy => SectionWriteError::Conflict,
                    _ => SectionWriteError::Unavailable,
                })?;
            }
        }
        self.services()?;
        Ok(())
    }

    /// Закрывает маршрут и прекращает выдачу тел, сохраняя изолированное состояние остальных экранов.
    pub fn stop(&self) {
        self.closed.send_replace(true);
    }
}

impl ProtectedChatConversation {
    /// Проверяет разрешение открытого экрана перед сетевой работой и перед выдачей строк.
    fn services(&self) -> Result<Arc<ProfileServices>, SectionReadError> {
        if *self.closed.borrow() {
            return Err(SectionReadError::StaleSession);
        }
        let services = self
            .profile
            .upgrade()
            .ok_or(SectionReadError::StaleSession)?;
        verify_activation(&services, &self.activation)?;
        verify_mode(&services, &self.activation, self.scope)?;
        Ok(services)
    }

    /// Подтверждает композер отдельно от выдачи нового снимка после получения ключа.
    fn refresh_composer_later(&self) -> Result<(), SectionReadError> {
        let services = self.services()?;
        let scope = self.scope;
        let activation = self.activation.clone();
        let window = self.window.clone();
        let changed = self.changed.clone();
        let mut closed = self.closed.subscribe();
        let _runtime = services.enter_realtime();
        let worker_services = services.clone();
        tokio::spawn(async move {
            let services = worker_services;
            let composer = tokio::select! {
                biased;
                _ = closed.wait_for(|closed| *closed) => return,
                target = resolve_composer(&services, &activation, scope) => target,
            };
            let mut window = window.lock().await;
            if !*closed.borrow() && verify_activation(&services, &activation).is_ok() {
                window.composer = composer;
                changed.send_modify(|value| *value = value.wrapping_add(1));
            }
        });
        Ok(())
    }
}

/// Подтверждает точный показ под действующим Auth, прежде чем Core сможет читать ключи.
fn verify_activation(
    services: &ProfileServices,
    activation: &EncryptionActivation,
) -> Result<(), SectionReadError> {
    let session = activation.session();
    let engine = &services
        .encryption
        .ready()
        .ok_or(SectionReadError::Denied)?
        .engine;
    let profile_closed = services.media_closed.borrow();
    if *profile_closed || !engine.is_active(activation) {
        return Err(SectionReadError::StaleSession);
    }
    services
        .auth
        .with_confirmed_generation(&session.owner, session.generation, || ())?;
    Ok(())
}

/// Сверяет режим с каталогом самого владельца. Точное право чтения дополнительно проверяет Core истории.
fn verify_mode(
    services: &ProfileServices,
    activation: &EncryptionActivation,
    scope: HistoryScope,
) -> Result<(), SectionReadError> {
    let session = activation.session();
    if services.source.cached_chat_encryption(
        &services.sync,
        &session.owner,
        session.generation,
        scope.stream_id,
    ) != Some(true)
    {
        return Err(SectionReadError::Denied);
    }
    Ok(())
}

/// Сверяет тему и поколение ключа для принятия текста Core.
async fn resolve_composer(
    services: &ProfileServices,
    activation: &EncryptionActivation,
    scope: HistoryScope,
) -> Composer {
    match services
        .source
        .encrypted_send_key(&services.sync, activation, scope)
        .await
    {
        Ok(target) => Composer::Ready(target),
        Err(EncryptedMessageError::Key(EncryptionError::MissingKey)) => Composer::Locked,
        Err(_) => Composer::Unavailable,
    }
}

/// Читает подтверждённое окно и исходящую очередь. Выход содержит только данные текущего владельца.
fn snapshot(
    services: &ProfileServices,
    activation: &EncryptionActivation,
    scope: HistoryScope,
    window_id: i64,
    composer: ProtectedComposerState,
) -> Result<ProtectedChatSnapshot, SectionReadError> {
    verify_activation(services, activation)?;
    verify_mode(services, activation, scope)?;
    let engine = &services
        .encryption
        .ready()
        .ok_or(SectionReadError::Denied)?
        .engine;
    let session = activation.session();
    let window = services
        .sync
        .refresh_history_window(&session.owner, session.generation, scope, window_id)?
        .filter(|window| !window.needs_refresh)
        .ok_or(SectionReadError::Denied)?;
    let mut keys = engine.subscribe();
    let own_user = session.owner.user_id.parse::<Uuid>().ok();
    let mut confirmed = HashSet::new();
    let mut rows: Vec<_> = window
        .messages
        .iter()
        .filter_map(|row| {
            confirmed.insert(row.id);
            let MessageBody::Encrypted { key_id, ciphertext } = &row.body else {
                return None;
            };
            let (body, state) =
                project_body(engine, activation, row.stream_id, *key_id, ciphertext);
            Some(ProtectedChatRow {
                id: row.id.to_string(),
                body,
                state,
                own: own_user.is_some() && row.metadata.author_id == own_user,
                sent_at: Some(row.metadata.created_at.as_str().into()),
                delivery: ChatMessageDelivery::Confirmed,
            })
        })
        .collect();
    let outgoing = services
        .sync
        .outbox(&session.owner, session.generation, scope)?;
    rows.extend(outgoing.into_iter().filter_map(|entry| {
        if confirmed.contains(&entry.snapshot.public_id) {
            return None;
        }
        let PreparedSendBody::Encrypted {
            key_id,
            ciphertext,
            device_id,
        } = entry.snapshot.body
        else {
            return None;
        };
        if device_id != session.device_id {
            return None;
        }
        let (body, state) = project_body(
            engine,
            activation,
            entry.snapshot.stream_id,
            key_id,
            &ciphertext,
        );
        Some(ProtectedChatRow {
            id: entry.snapshot.public_id.to_string(),
            body,
            state,
            own: true,
            sent_at: None,
            delivery: match entry.status {
                DeliveryStatus::Waiting => ChatMessageDelivery::Waiting,
                DeliveryStatus::Sending => ChatMessageDelivery::Sending,
                DeliveryStatus::Unknown => ChatMessageDelivery::Uncertain,
                DeliveryStatus::Blocked(_) | DeliveryStatus::Rejected(_) => {
                    ChatMessageDelivery::Failed
                }
            },
        })
    }));
    // Уведомление об отзыве во время сборки делает весь снимок устаревшим.
    loop {
        match keys.try_recv() {
            Ok(event) if event.activation == *activation && event.stream_id == scope.stream_id => {
                return Err(SectionReadError::StaleSession);
            }
            Err(
                broadcast::error::TryRecvError::Lagged(_) | broadcast::error::TryRecvError::Closed,
            ) => return Err(SectionReadError::StaleSession),
            Err(broadcast::error::TryRecvError::Empty) => break,
            _ => {}
        }
    }
    verify_activation(services, activation)?;
    verify_mode(services, activation, scope)?;
    // Журнал мог отозвать только тему, оставив канал и выбранное устройство доступными.
    if !services
        .sync
        .refresh_history_window(&session.owner, session.generation, scope, window_id)?
        .is_some_and(|window| !window.needs_refresh)
    {
        return Err(SectionReadError::Denied);
    }
    Ok(ProtectedChatSnapshot {
        rows,
        has_older: matches!(window.older, HistoryEdge::More(_)),
        composer,
    })
}

/// Копирует в ответ только успешно открытое тело. Конверт и ключ через FFI не проходят.
fn project_body(
    engine: &MessageEncryption,
    activation: &EncryptionActivation,
    stream: Uuid,
    key: Uuid,
    ciphertext: &str,
) -> (Option<String>, ProtectedMessageState) {
    match engine.read_protected_body(activation, stream, key, ciphertext, str::to_owned) {
        Ok(text) => (Some(text), ProtectedMessageState::Visible),
        Err(DecryptionError::MissingKey) => (None, ProtectedMessageState::Locked),
        Err(_) => (None, ProtectedMessageState::Unavailable),
    }
}

impl From<EncryptedMessageError> for ProtectedChatSendError {
    /// Переносит проверенные причины отказа композера без деталей ключа или конверта.
    fn from(error: EncryptedMessageError) -> Self {
        match error {
            EncryptedMessageError::Auth(error) => SectionWriteError::from(error).into(),
            EncryptedMessageError::Destination(
                DirectSendError::TopicClosed | DirectSendError::TopicUnavailable,
            ) => Self::Conflict,
            EncryptedMessageError::Destination(DirectSendError::EncryptionUnavailable) => {
                Self::Unavailable
            }
            EncryptedMessageError::Destination(error) => SectionWriteError::from(error).into(),
            EncryptedMessageError::History(error) => {
                SectionWriteError::from(SectionReadError::from(error)).into()
            }
            EncryptedMessageError::Queue(error) => SectionWriteError::from(error).into(),
            EncryptedMessageError::Sync(error) => {
                SectionWriteError::from(SectionReadError::from(error)).into()
            }
            EncryptedMessageError::Key(EncryptionError::Stale)
            | EncryptedMessageError::RouteClosed => Self::StaleSession,
            EncryptedMessageError::Key(EncryptionError::MissingKey) => Self::MissingCurrentKey,
            EncryptedMessageError::TopicChanged => Self::Conflict,
            EncryptedMessageError::Transport(SendError::Unknown) => Self::UnknownOutcome,
            _ => Self::Unavailable,
        }
    }
}

impl From<SectionWriteError> for ProtectedChatSendError {
    /// Использует принятую классификацию входа, доступа и версии маршрута Android.
    fn from(error: SectionWriteError) -> Self {
        match error {
            SectionWriteError::StaleSession => Self::StaleSession,
            SectionWriteError::Denied | SectionWriteError::NotFound => Self::Denied,
            SectionWriteError::Unavailable => Self::Unavailable,
            SectionWriteError::InvalidInput => Self::InvalidInput,
            SectionWriteError::Conflict => Self::Conflict,
            SectionWriteError::UnknownOutcome => Self::UnknownOutcome,
        }
    }
}

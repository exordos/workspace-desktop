//! Связывает экран личного чата или темы с историей и отправкой Core.
//! Здесь описаны снимки, подписка экрана и запросы к Core.

mod attachments;
mod message_actions;
pub(crate) mod preview_directory;
mod received_attachments;

use std::{
    collections::HashSet,
    fmt,
    sync::{Arc, Mutex},
    thread,
};

use futures::{StreamExt, lock::Mutex as AsyncMutex};
use tokio::{
    runtime::Builder,
    sync::{broadcast, mpsc, oneshot, watch},
};
use workspace_core::{
    auth::Auth,
    context::{OwnerContext as CoreOwnerContext, SessionGeneration},
    messenger::{
        MessengerSource,
        folders::Folders,
        history::{MediaAccess, OpenHistoryError},
        message_actions::is_plain_edit_candidate,
        send::CurrentPlainSendTarget,
    },
    storage::{
        DeliveryStatus, HistoryEdge, HistoryMessage, HistoryScope, HistoryWindow, StorageError,
    },
    sync::{
        HistoryRevocation, PrepareSendError, Sync as CoreSync, SyncChange, SyncError, SyncUpdate,
    },
};

use crate::{folders::topic_visible, login::OwnerContext};

use attachments::AttachmentTransfer;
pub use attachments::{
    MobileAttachmentError, MobileAttachmentUpload, MobileAttachmentUploadSnapshot,
    MobileAttachmentUploadStatus, mobile_attachment_max_bytes,
};
use message_actions::MessageAction;
pub use message_actions::{MobileMessageReaction, MobileReactionToggle};
use received_attachments::OpenReceivedAttachment;
pub use received_attachments::{
    MobileReceivedAttachment, MobileReceivedAttachmentError, MobileReceivedAttachmentKind,
    MobileReceivedAttachmentLease,
};

/// Состояние открытия или повторного запроса истории.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileHistoryStatus {
    Loading,    // Открываем историю или повторяем запрос.
    Ready,      // Core подтвердил окно.
    Failed,     // Запрос можно повторить. Подтверждённые строки остаются видимы.
    AccessLost, // История больше недоступна, строки удалены из снимка.
}

/// Доступность более старых сообщений.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileHistoryOlder {
    Available, // Core сохранил маркер предыдущей страницы.
    Loading,   // Загружается предыдущая страница.
    End,       // Маркера для продолжения пока нет.
}

/// Направление сообщения относительно вошедшего пользователя.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileHistoryDirection {
    Incoming, // Автор другой или неизвестен.
    Outgoing, // UUID автора совпадает с UUID вошедшего пользователя.
}

/// Доступность ввода открытого текста для точного адреса подписки.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileComposerAvailability {
    Checking,    // Core ещё проверяет назначение.
    Ready,       // Core разрешил обычный текст для точной темы.
    Unavailable, // Core не подтвердил обычную отправку.
}

/// Доставка обычной строки в списке сообщений.
#[derive(uniffi::Enum, Clone, Copy, Eq, PartialEq)]
pub enum MobileHistoryDelivery {
    Confirmed, // Строка подтверждена сервером.
    Waiting,   // Core записал снимок и ждёт возможности отправить его.
    Sending,   // Запрос выполняется.
    Unknown,   // Core проверяет исход уже начатой попытки.
    Blocked,   // Проверка доступа или формата остановила отправку до запроса.
    Rejected,  // Получен окончательный отказ.
}

impl From<DeliveryStatus> for MobileHistoryDelivery {
    /// Переводит статус очереди Core в статус строки для Swift.
    fn from(status: DeliveryStatus) -> Self {
        match status {
            DeliveryStatus::Waiting => Self::Waiting,
            DeliveryStatus::Sending => Self::Sending,
            DeliveryStatus::Unknown => Self::Unknown,
            DeliveryStatus::Blocked(_) => Self::Blocked,
            DeliveryStatus::Rejected(_) => Self::Rejected,
        }
    }
}

/// Обычное сообщение из истории или очереди отправки.
#[derive(uniffi::Record, Clone, Eq, PartialEq)]
pub struct MobileHistoryRow {
    pub id: String,                                          // Публичный UUID сообщения.
    pub body: String, // Текст для показа обычной строкой без интерпретации Markdown.
    pub sent_at: String, // Серверное время в UTC, пустая строка до подтверждения.
    pub delivery: MobileHistoryDelivery, // Текущее состояние доставки.
    pub direction: MobileHistoryDirection, // Сторона сообщения.
    pub received_attachments: Vec<MobileReceivedAttachment>, // Прямые вложения подтверждённой строки.
    pub reactions: Vec<MobileMessageReaction>, // Подтверждённые группы реакций этого входа.
    pub editable: bool, // Ядро подтвердило, что этот текст можно предложить для правки.
    pub updated_at: Option<String>, // Время последней правки. None, если сервер его не передал.
}

impl MobileHistoryRow {
    /// Преобразует серверное сообщение в видимую строку обычного текста.
    fn confirmed(row: &HistoryMessage, address: &Address) -> Option<Self> {
        let own_user = address.owner.user_id.parse().ok();
        let body = row.body.markdown()?;
        Some(Self {
            id: row.id.to_string(),
            body: body.to_owned(),
            sent_at: row.metadata.created_at.as_str().to_owned(),
            direction: if own_user.is_some() && row.metadata.author_id == own_user {
                MobileHistoryDirection::Outgoing
            } else {
                MobileHistoryDirection::Incoming
            },
            delivery: MobileHistoryDelivery::Confirmed,
            reactions: row
                .reactions
                .iter()
                .map(MobileMessageReaction::from)
                .collect(),
            received_attachments: received_attachments::references(row, address),
            editable: is_plain_edit_candidate(&address.owner, row),
            updated_at: row
                .metadata
                .updated_at
                .as_ref()
                .map(|time| time.as_str().to_owned()),
        })
    }
}

/// Полное видимое состояние окна одного личного чата или темы.
#[derive(uniffi::Record, Clone, Eq, PartialEq)]
pub struct MobileHistorySnapshot {
    pub owner: OwnerContext, // Аккаунт, организация и проект, которым принадлежит окно.
    pub generation: u64,     // Поколение подтверждённого входа.
    pub chat_id: String,     // UUID стрима разговора.
    pub topic_id: Option<String>, // Точная тема. None у истории личного чата.
    pub status: MobileHistoryStatus, // Состояние последнего запроса.
    pub composer: MobileComposerAvailability, // Разрешение Core на обычную отправку.
    pub older: MobileHistoryOlder, // Доступность предыдущей страницы.
    pub rows: Vec<MobileHistoryRow>, // Видимые сообщения в порядке от старых к новым.
}

/// Ошибка открытия подписки или постановки запроса в очередь.
#[derive(uniffi::Error, Clone, Copy, Debug, Eq, PartialEq)]
pub enum MobileHistoryError {
    InvalidChat,             // В адресе разговора ожидался UUID.
    InvalidTopic,            // В адресе темы ожидался UUID.
    ConversationUnavailable, // Точной темы нет в доступном каталоге.
    SessionUnavailable,      // Владелец или поколение уже недоступны.
    WorkerUnavailable,       // Рабочий поток истории не запущен или завершился.
    Closed,                  // Профиль или подписка закрылся.
    InvalidMessage,          // Core отклонил текст до записи.
    ComposerUnavailable,     // Точная цель или разрешённый формат изменились.
    QueueWriteFailed,        // Core не сохранил снимок отправки.
    MessageUnavailable,      // Строка не подтверждена или больше не доступна по этому адресу.
    EditUnavailable,         // Core не подтвердил обычную правку выбранной строки.
    StaleMessage,            // Редактор начал работу с уже заменённой версией.
    ActionBusy,              // Рабочий поток уже обрабатывает запрос.
    ActionFailed,            // Core не подтвердил действие.
    ActionUnconfirmed,       // Операция могла завершиться на сервере, нужна сверка.
}

impl fmt::Display for MobileHistoryError {
    /// Возвращает название причины без сетевых данных и содержимого сообщений.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, formatter)
    }
}

impl std::error::Error for MobileHistoryError {}

/// Сервисы истории того же профиля, из которого работает каталог.
#[derive(Clone)]
pub(crate) struct HistoryServices {
    pub(crate) source: Arc<MessengerSource>, // Общий источник REST для каталога и истории.
    pub(crate) sync: Arc<CoreSync>,          // Тот же Auth и файл SQLite, что использует каталог.
    pub(crate) previews: Option<Arc<preview_directory::PreviewDirectory>>, // Каталог копий, если включён локальный кэш.
    pub(crate) folders: Folders, // Активный каталог и папки из того же файла SQLite.
}

/// Адрес одного подтверждённого входа и точной области истории.
struct Address {
    owner: CoreOwnerContext,       // Полный контекст владельца из Auth.
    generation: SessionGeneration, // Поколение на момент открытия.
    scope: HistoryScope,           // Личный чат или стрим с точной темой.
    folders: Option<Folders>,      // Источник активного каталога для окна темы.
}

impl Address {
    /// Выполняет короткое действие, пока поколение владельца подтверждено.
    fn confirmed<T>(&self, auth: &Auth, action: impl FnOnce() -> T) -> Option<T> {
        auth.with_confirmed_generation(&self.owner, self.generation, action)
            .ok()
    }

    /// Проверяет, что точная тема остаётся видимой в активном каталоге.
    fn visible(&self, auth: &Auth) -> bool {
        self.folders.as_ref().is_none_or(|folders| {
            folders
                .snapshot(auth, &self.owner, self.generation)
                .is_ok_and(|snapshot| topic_visible(&snapshot, self.scope))
        })
    }

    /// Сверяет, относится ли точное изменение Core к открытому окну.
    fn includes(&self, changed: HistoryScope) -> bool {
        self.scope.stream_id == changed.stream_id
            && (self.scope.topic_id.is_none() || self.scope.topic_id == changed.topic_id)
    }

    /// Сверяет владельца и вход событий и не пропускает события соседнего аккаунта.
    fn receives(&self, event: &SyncUpdate) -> bool {
        event.context == self.owner && event.generation == self.generation
    }

    /// Собирает начальный или пустой снимок, не раскрывая строки отозванного окна.
    fn snapshot(
        &self,
        status: MobileHistoryStatus,
        window: Option<&HistoryWindow>,
    ) -> MobileHistorySnapshot {
        let rows = window
            .into_iter()
            .flat_map(|window| &window.messages)
            .filter_map(|row| MobileHistoryRow::confirmed(row, self))
            .collect();
        MobileHistorySnapshot {
            owner: self.owner.clone().into(),
            generation: self.generation.0,
            chat_id: self.scope.stream_id.to_string(),
            topic_id: self.scope.topic_id.map(|id| id.to_string()),
            status,
            composer: if status == MobileHistoryStatus::Loading {
                MobileComposerAvailability::Checking
            } else {
                MobileComposerAvailability::Unavailable
            },
            older: if window.is_some_and(|window| matches!(window.older, HistoryEdge::More(_))) {
                MobileHistoryOlder::Available
            } else {
                MobileHistoryOlder::End
            },
            rows,
        }
    }
}

/// Команда экрана, которая запускается, только когда предыдущая операция закончилась.
#[derive(Clone, Copy)]
enum Command {
    Older, // Загрузить предыдущую страницу текущего окна.
    Retry, // Повторить последнее действие после ошибки.
}

/// Одна отправка с уже подтверждённой темой и политикой на момент нажатия.
struct SendText {
    target: CurrentPlainSendTarget, // Замороженный адрес и формат назначения.
    markdown: String,               // Текст редактора для записи в очередь Core.
    attachment: Option<Arc<AttachmentTransfer>>, // Временная квитанция, пока очередь не приняла файл.
    reply: oneshot::Sender<Result<String, MobileHistoryError>>, // UUID после сохранения.
}

/// Данные редактора, согласованные с состоянием окна и его закрытием.
#[derive(Default)]
struct Composer {
    target: Option<CurrentPlainSendTarget>, // Разрешение Core на ввод в текущем окне.
    closed: bool,                           // Окно закрылось. Новая запись в очередь запрещена.
}

/// Состояние чтения, которое не позволяет двум next получить один снимок.
struct Reader {
    snapshots: watch::Receiver<MobileHistorySnapshot>, // Последнее состояние экрана.
    first: bool,                                       // Начальный снимок ещё не отдан.
    terminal: bool,                                    // Уведомление об отзыве уже отдано.
}

/// Подписка экрана на историю конкретного владельца, поколения и чата.
#[derive(uniffi::Object)]
pub struct MobileHistorySubscription {
    auth: Auth,                // Подтверждает актуальность снимка перед передачей.
    address: Arc<Address>,     // Неизменный адрес этой подписки.
    services: HistoryServices, // Сервисы исходного профиля для загрузки файла.
    snapshots: watch::Receiver<MobileHistorySnapshot>, // Последнее состояние для постановки команд.
    reader: AsyncMutex<Reader>, // Последовательное чтение полных снимков.
    commands: Mutex<Option<mpsc::Sender<Command>>>, // None после закрытия подписки.
    sends: mpsc::Sender<SendText>, // Передаёт текст в рабочий поток.
    previews: mpsc::Sender<OpenReceivedAttachment>, // Запрашивает допуск к вложению текущего окна.
    actions: mpsc::Sender<MessageAction>, // Передаёт действие над подтверждённой строкой.
    composer: Arc<Mutex<Composer>>, // Согласует снимок назначения, отправку и закрытие.
    busy: Arc<Mutex<bool>>,    // Одна операция за раз, включая открытие.
    close: watch::Sender<bool>, // Будит рабочий поток и ожидающий next.
}

impl MobileHistorySubscription {
    /// Привязывает историю к подтверждённому входу и запускает первый запрос.
    pub(crate) fn open(
        auth: &Auth,
        services: HistoryServices,
        owner: CoreOwnerContext,
        generation: SessionGeneration,
        stream_id: &str,
        topic_id: Option<&str>,
    ) -> Result<Self, MobileHistoryError> {
        let scope = HistoryScope {
            stream_id: stream_id
                .parse()
                .map_err(|_| MobileHistoryError::InvalidChat)?,
            topic_id: topic_id
                .map(str::parse)
                .transpose()
                .map_err(|_| MobileHistoryError::InvalidTopic)?,
        };
        let address = Arc::new(Address {
            owner,
            generation,
            scope,
            folders: scope.topic_id.map(|_| services.folders.clone()),
        });
        address
            .confirmed(auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !address.visible(auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let runtime = Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?;
        let (updates, snapshots) =
            watch::channel(address.snapshot(MobileHistoryStatus::Loading, None));
        let (commands, requests) = mpsc::channel(1);
        let (sends, send_requests) = mpsc::channel(1);
        let (actions, action_requests) = mpsc::channel(1);
        let (previews, preview_requests) = mpsc::channel(1);
        let (close, closed) = watch::channel(false);
        let composer = Arc::new(Mutex::new(Composer::default()));
        let busy = Arc::new(Mutex::new(true));
        let worker = Worker {
            auth: auth.clone(),
            address: Arc::clone(&address),
            services: services.clone(),
            updates,
            busy: Arc::clone(&busy),
            window: None,
            media_access: None,
            composer: Arc::clone(&composer),
            known_outgoing: HashSet::new(),
        };
        thread::Builder::new()
            .name("mobile-history".into())
            .spawn(move || {
                runtime.block_on(worker.run(
                    requests,
                    send_requests,
                    action_requests,
                    preview_requests,
                    closed,
                ));
                runtime.shutdown_background();
            })
            .map_err(|_| MobileHistoryError::WorkerUnavailable)?;
        Ok(Self {
            auth: auth.clone(),
            address,
            services,
            reader: AsyncMutex::new(Reader {
                snapshots: snapshots.clone(),
                first: true,
                terminal: false,
            }),
            snapshots,
            commands: Mutex::new(Some(commands)),
            sends,
            actions,
            previews,
            composer,
            busy,
            close,
        })
    }

    /// Ставит команду в очередь, если экран может выполнить её в текущем состоянии.
    fn enqueue(&self, command: Command) -> Result<(), MobileHistoryError> {
        let commands = self.commands.lock().unwrap();
        let commands = commands.as_ref().ok_or(MobileHistoryError::Closed)?;
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !self.address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let mut busy = self.busy.lock().unwrap();
        if *busy {
            return Ok(());
        }
        let snapshot = self.snapshots.borrow();
        let allowed = match command {
            Command::Older => {
                snapshot.status == MobileHistoryStatus::Ready
                    && snapshot.older == MobileHistoryOlder::Available
            }
            Command::Retry => snapshot.status == MobileHistoryStatus::Failed,
        };
        if allowed {
            commands
                .try_send(command)
                .map_err(|_| MobileHistoryError::WorkerUnavailable)?;
            *busy = true;
        }
        Ok(())
    }

    /// Принимает действия только для строк уже подтверждённого снимка открытого экрана.
    async fn request_message_action<T>(
        &self,
        id: &str,
        build: impl FnOnce(oneshot::Sender<Result<T, MobileHistoryError>>) -> MessageAction,
    ) -> Result<T, MobileHistoryError> {
        if *self.close.borrow() {
            return Err(MobileHistoryError::Closed);
        }
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !self.address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        {
            let snapshot = self.snapshots.borrow();
            if snapshot.status != MobileHistoryStatus::Ready
                || !snapshot
                    .rows
                    .iter()
                    .any(|row| row.id == id && row.delivery == MobileHistoryDelivery::Confirmed)
            {
                return Err(MobileHistoryError::MessageUnavailable);
            }
        }
        let (reply, result) = oneshot::channel();
        self.actions
            .try_send(build(reply))
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => MobileHistoryError::ActionBusy,
                mpsc::error::TrySendError::Closed(_) => MobileHistoryError::ConversationUnavailable,
            })?;
        result.await.unwrap_or_else(|_| {
            Err(if *self.close.borrow() {
                MobileHistoryError::Closed
            } else if self.address.confirmed(&self.auth, || ()).is_none() {
                MobileHistoryError::SessionUnavailable
            } else {
                MobileHistoryError::ConversationUnavailable
            })
        })
    }
    /// Передаёт текст и, если есть, подтверждённый файл в общую очередь истории.
    async fn request_send(
        &self,
        markdown: String,
        attachment: Option<Arc<AttachmentTransfer>>,
    ) -> Result<String, MobileHistoryError> {
        if *self.close.borrow() {
            return Err(MobileHistoryError::Closed);
        }
        self.address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !self.address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        let (reply, result) = oneshot::channel();
        {
            let composer = self.composer.lock().unwrap();
            if composer.closed {
                return Err(MobileHistoryError::Closed);
            }
            let target = composer
                .target
                .clone()
                .ok_or(MobileHistoryError::ComposerUnavailable)?;
            self.sends
                .try_send(SendText {
                    target,
                    markdown,
                    attachment,
                    reply,
                })
                .map_err(|_| MobileHistoryError::ComposerUnavailable)?;
        }
        result.await.unwrap_or_else(|_| {
            Err(if *self.close.borrow() {
                MobileHistoryError::Closed
            } else if self.address.confirmed(&self.auth, || ()).is_none() {
                MobileHistoryError::SessionUnavailable
            } else {
                MobileHistoryError::ConversationUnavailable
            })
        })
    }
}

#[uniffi::export]
impl MobileHistorySubscription {
    /// Ждёт новый снимок. После отзыва передаёт пустое состояние, после закрытия возвращает None.
    pub async fn next(&self) -> Option<MobileHistorySnapshot> {
        let mut closed = self.close.subscribe();
        let mut reader = self.reader.lock().await;
        if reader.terminal || *closed.borrow() {
            return None;
        }
        if !reader.first {
            tokio::select! {
                biased;
                _ = closed.changed() => return None,
                changed = reader.snapshots.changed() => { changed.ok()?; }
            }
        }
        if *closed.borrow() {
            return None;
        }
        reader.first = false;
        let snapshot = self
            .address
            .visible(&self.auth)
            .then(|| {
                self.address
                    .confirmed(&self.auth, || reader.snapshots.borrow_and_update().clone())
            })
            .flatten()
            .unwrap_or_else(|| self.address.snapshot(MobileHistoryStatus::AccessLost, None));
        reader.terminal = snapshot.status == MobileHistoryStatus::AccessLost;
        Some(snapshot)
    }

    /// Запрашивает предыдущую страницу, если Core сохранил её маркер.
    pub fn load_older(&self) -> Result<(), MobileHistoryError> {
        self.enqueue(Command::Older)
    }

    /// Повторяет открытие или предыдущую страницу после сбоя.
    pub fn retry(&self) -> Result<(), MobileHistoryError> {
        self.enqueue(Command::Retry)
    }

    /// Фиксирует текст для проверенной темы. Возвращает публичный UUID после записи Core.
    pub async fn send_text(&self, markdown: String) -> Result<String, MobileHistoryError> {
        if markdown.trim().is_empty() {
            return Err(MobileHistoryError::InvalidMessage);
        }
        self.request_send(markdown, None).await
    }

    /// Переключает реакцию владельца на подтверждённую строку этого окна.
    pub async fn toggle_reaction(
        &self,
        message_id: String,
        emoji: String,
    ) -> Result<MobileReactionToggle, MobileHistoryError> {
        self.request_message_action(&message_id, |reply| MessageAction::ToggleReaction {
            message_id: message_id.clone(),
            emoji,
            reply,
        })
        .await
    }

    /// Сохраняет обычный текст, если версия строки всё ещё совпадает с версией редактора.
    pub async fn edit_text(
        &self,
        message_id: String,
        expected_body: String,
        expected_updated_at: Option<String>,
        markdown: String,
    ) -> Result<(), MobileHistoryError> {
        self.request_message_action(&message_id, |reply| MessageAction::EditText {
            message_id: message_id.clone(),
            expected_body,
            expected_updated_at,
            markdown,
            reply,
        })
        .await
    }

    /// Прерывает фоновую работу и ожидающие чтения. Повторный вызов безопасен.
    pub fn close(&self) {
        self.composer.lock().unwrap().closed = true;
        self.commands.lock().unwrap().take();
        self.close.send_replace(true);
    }
}

impl Drop for MobileHistorySubscription {
    /// Прерывает рабочий поток при освобождении экрана.
    fn drop(&mut self) {
        self.close();
    }
}

/// Последовательная работа подписки с окнами Core.
struct Worker {
    auth: Auth,            // Проверяет сессию до публикации и прерывает запрос после выхода.
    address: Arc<Address>, // Адрес неизменен на протяжении работы.
    services: HistoryServices, // Общие сервисы профиля.
    updates: watch::Sender<MobileHistorySnapshot>, // Публикует только последние подтверждённые строки.
    busy: Arc<Mutex<bool>>, // Синхронизирует принятие команды с публикацией результата.
    media_access: Option<MediaAccess>, // Допуск от последнего подтверждённого открытия.
    window: Option<HistoryWindow>, // Последнее подтверждённое окно Core.
    composer: Arc<Mutex<Composer>>, // Замороженная цель отправки и граница закрытия.
    known_outgoing: HashSet<String>, // Публичные UUID строк очереди и подтверждений.
}

/// Операция рабочего потока и цель для повтора.
#[derive(Clone, Copy)]
enum Request {
    Latest,     // Сверить доступ и открыть хвост.
    Older(i64), // Расширить окно с внутренним ID Core.
}

impl Worker {
    /// Обрабатывает запросы до закрытия, отзыва чата или завершения входа.
    async fn run(
        mut self,
        requests: mpsc::Receiver<Command>,
        sends: mpsc::Receiver<SendText>,
        actions: mpsc::Receiver<MessageAction>,
        previews: mpsc::Receiver<OpenReceivedAttachment>,
        mut closed: watch::Receiver<bool>,
    ) {
        let mut sessions = std::pin::pin!(self.auth.subscribe());
        let auth = self.auth.clone();
        let address = self.address.clone();
        let updates = self.updates.clone();
        let access_changes = self.services.sync.subscribe();
        let changes = access_changes.resubscribe();
        let composer = self.composer.clone();
        let folder_changes = address.folders.as_ref().map(Folders::subscribe);
        tokio::select! {
            biased;
            _ = closed.changed() => {},
            () = async {
                loop {
                    if sessions.next().await.is_none() || address.confirmed(&auth, || ()).is_none() {
                        return;
                    }
                }
            } => {
                updates.send_replace(address.snapshot(MobileHistoryStatus::AccessLost, None));
            },
            () = Self::wait_for_topic_loss(&address, &auth, folder_changes) => {
                updates.send_replace(address.snapshot(MobileHistoryStatus::AccessLost, None));
            },
            () = Self::wait_for_revocation(&address, access_changes) => {
                updates.send_replace(address.snapshot(MobileHistoryStatus::AccessLost, None));
            },
            () = self.load(requests, sends, actions, previews, changes) => {},
        }
        composer.lock().unwrap().target = None;
    }

    /// Останавливает окно при отзыве его стрима или темы из журнала Core.
    async fn wait_for_revocation(address: &Address, mut changes: broadcast::Receiver<SyncUpdate>) {
        loop {
            match changes.recv().await {
                Ok(event) if address.receives(&event) => match event.change {
                    SyncChange::HistoryAccessRevoked(HistoryRevocation::Stream(id))
                        if id == address.scope.stream_id =>
                    {
                        return;
                    }
                    SyncChange::HistoryAccessRevoked(HistoryRevocation::Topic {
                        stream_id,
                        topic_id,
                    }) if address.includes(HistoryScope {
                        stream_id,
                        topic_id: Some(topic_id),
                    }) =>
                    {
                        return;
                    }
                    SyncChange::MessengerReset => return,
                    _ => {}
                },
                Err(broadcast::error::RecvError::Lagged(_)) => return,
                Err(broadcast::error::RecvError::Closed) => return,
                _ => {}
            }
        }
    }

    /// Прерывает запрос или ожидание команды, когда каталог убирает точную тему.
    async fn wait_for_topic_loss(
        address: &Address,
        auth: &Auth,
        changes: Option<watch::Receiver<u64>>,
    ) {
        let Some(mut changes) = changes else {
            return std::future::pending().await;
        };
        while address.visible(auth) && changes.changed().await.is_ok() {}
    }

    /// Выполняет операции по одной и определяет, что можно повторить после ошибки.
    async fn load(
        &mut self,
        mut commands: mpsc::Receiver<Command>,
        mut sends: mpsc::Receiver<SendText>,
        mut actions: mpsc::Receiver<MessageAction>,
        mut previews: mpsc::Receiver<OpenReceivedAttachment>,
        mut changes: broadcast::Receiver<SyncUpdate>,
    ) {
        let mut request = Request::Latest;
        loop {
            let opening = matches!(request, Request::Latest);
            let result = match request {
                Request::Latest => self.latest().await,
                Request::Older(id) => self.older(id).await,
            };
            let status = match result {
                Ok(window) => {
                    self.window = Some(window);
                    MobileHistoryStatus::Ready
                }
                Err(OpenHistoryError::AccessLost) => {
                    self.media_access = None;
                    self.window = None;
                    self.updates
                        .send_replace(self.address.snapshot(MobileHistoryStatus::AccessLost, None));
                    return;
                }
                Err(error) => {
                    if matches!(
                        error,
                        OpenHistoryError::MessageMissing | OpenHistoryError::StaleWindow
                    ) {
                        request = Request::Latest;
                    }
                    MobileHistoryStatus::Failed
                }
            };
            let mut availability = self.updates.borrow().composer;
            if opening {
                self.composer.lock().unwrap().target = None;
                availability = if status == MobileHistoryStatus::Ready {
                    MobileComposerAvailability::Checking
                } else {
                    MobileComposerAvailability::Unavailable
                };
            }
            let snapshot = self.snapshot(status, availability);
            {
                let mut busy = self.busy.lock().unwrap();
                self.publish(snapshot);
                *busy = false;
            }
            if availability == MobileComposerAvailability::Checking {
                availability = self.check_composer(status).await;
            }
            request = loop {
                tokio::select! {
                    next = commands.recv() => match next {
                        Some(Command::Retry) => break request,
                        Some(Command::Older) => {
                            let Some(window) = &self.window else { return };
                            break Request::Older(window.id);
                        }
                        None => return,
                    },
                    Some(send) = sends.recv() => {
                        let result = self.submit(send.target, send.markdown, send.attachment).await;
                        if let Ok(id) = &result {
                            self.known_outgoing.insert(id.clone());
                            log::debug!("mobile_history event=send_queued message_id={id}");
                        } else if let Err(error) = &result {
                            log::debug!("mobile_history event=send_not_queued reason={error}");
                        }
                        let _ = send.reply.send(result);
                        self.refresh(status, availability);
                    },
                    Some(preview) = previews.recv() => {
                        self.authorize_preview(preview);
                    },
                    Some(action) = actions.recv() => {
                        self.apply_message_action(action).await;
                        self.refresh(status, availability);
                    },
                    change = changes.recv() => {
                        match change {
                            Ok(event) if self.address.receives(&event) => match event.change {
                                SyncChange::HistoryMessageCreated { scope, message_id }
                                    if self.address.includes(scope) => {
                                    self.known_outgoing.insert(message_id.to_string());
                                    self.refresh(status, availability);
                                }
                                SyncChange::HistoryMessageChanged { message_id }
                                | SyncChange::HistoryMessageReactionsChanged { message_id }
                                    if self.updates.borrow().rows.iter().any(|row| row.id == message_id.to_string()) =>
                                {
                                    self.refresh(status, availability);
                                }
                                SyncChange::OutboxChanged { scope } if self.address.includes(scope) => {
                                    self.refresh(status, availability);
                                }
                                SyncChange::MessengerSourceReady
                                    if availability == MobileComposerAvailability::Unavailable && self.window.is_some() => {
                                    availability = self.check_composer(status).await;
                                }
                                _ => {}
                            },
                            Err(broadcast::error::RecvError::Lagged(_)) => self.refresh(status, availability),
                            Err(broadcast::error::RecvError::Closed) => return,
                            _ => {}
                        }
                    },
                }
            };
        }
    }

    /// Запрашивает разрешение Core для текущего владельца, входа и области.
    async fn resolve_target(&self) -> Result<CurrentPlainSendTarget, MobileHistoryError> {
        let address = &self.address;
        self.services
            .source
            .resolve_current_plain_send(
                &self.services.sync,
                &address.owner,
                address.generation,
                address.scope,
            )
            .await
            .map_err(|_| MobileHistoryError::ComposerUnavailable)
    }

    /// Публикует доступность ввода после запроса назначения.
    async fn check_composer(&mut self, status: MobileHistoryStatus) -> MobileComposerAvailability {
        let target = self.resolve_target().await.ok();
        let availability = if target.is_some() {
            MobileComposerAvailability::Ready
        } else {
            MobileComposerAvailability::Unavailable
        };
        self.composer.lock().unwrap().target = target;
        let snapshot = self.snapshot(status, availability);
        self.publish(snapshot);
        availability
    }

    /// Снова проверяет замороженное назначение и сохраняет одну запись очереди Core.
    async fn submit(
        &self,
        frozen: CurrentPlainSendTarget,
        markdown: String,
        attachment: Option<Arc<AttachmentTransfer>>,
    ) -> Result<String, MobileHistoryError> {
        let target = self.resolve_target().await?;
        let address = &self.address;
        let mut composer = self.composer.lock().unwrap();
        if composer.closed {
            return Err(MobileHistoryError::Closed);
        }
        address
            .confirmed(&self.auth, || ())
            .ok_or(MobileHistoryError::SessionUnavailable)?;
        if !address.visible(&self.auth) {
            return Err(MobileHistoryError::ConversationUnavailable);
        }
        if !target.same_destination(&frozen) {
            // Следующее нажатие использует свежий адрес. Текущее оставляет текст редактору.
            composer.target = Some(target);
            return Err(MobileHistoryError::ComposerUnavailable);
        }
        let save = |target: &CurrentPlainSendTarget, markdown| {
            self.services
                .sync
                .prepare_current_plain_send(target, markdown)
                .map(|saved| saved.public_id.to_string())
                .map_err(|error| match error {
                    PrepareSendError::InvalidText => MobileHistoryError::InvalidMessage,
                    PrepareSendError::Sync(SyncError::Auth(_)) => {
                        MobileHistoryError::SessionUnavailable
                    }
                    PrepareSendError::Sync(SyncError::Storage(StorageError::StaleDraftAccess)) => {
                        MobileHistoryError::ComposerUnavailable
                    }
                    _ => MobileHistoryError::QueueWriteFailed,
                })
        };
        if let Some(attachment) = attachment {
            attachment.commit(address, &target, markdown, save)
        } else {
            save(&target, markdown)
        }
    }

    /// Читает очередь перед историей, чтобы подтверждение между чтениями не оставило дубль.
    fn snapshot(
        &mut self,
        status: MobileHistoryStatus,
        availability: MobileComposerAvailability,
    ) -> MobileHistorySnapshot {
        let address = &self.address;
        let sync = &self.services.sync;
        let Some(window) = &mut self.window else {
            let mut snapshot = address.snapshot(status, None);
            snapshot.composer = availability;
            return snapshot;
        };
        let outbox = sync
            .outbox(&address.owner, address.generation, address.scope)
            .unwrap_or_default();
        let queued = outbox
            .iter()
            .map(|entry| entry.snapshot.public_id.to_string())
            .collect::<HashSet<_>>();
        self.known_outgoing.extend(queued.iter().cloned());
        if let Ok(Some(refreshed)) = sync.refresh_history_window(
            &address.owner,
            address.generation,
            address.scope,
            window.id,
        ) {
            *window = refreshed;
        }
        let mut snapshot = address.snapshot(status, Some(window));
        snapshot.composer = availability;
        let mut ids = snapshot
            .rows
            .iter()
            .map(|row| row.id.clone())
            .collect::<HashSet<_>>();
        self.known_outgoing.retain(|id| !ids.contains(id));
        if !matches!(window.newer, HistoryEdge::More(_)) && !self.known_outgoing.is_empty() {
            let candidates = self
                .known_outgoing
                .iter()
                .filter_map(|id| id.parse().ok())
                .collect::<Vec<_>>();
            let confirmed = sync.confirmed_outgoing(
                &address.owner,
                address.generation,
                address.scope,
                &candidates,
            );
            let mut rows = confirmed
                .iter()
                .flatten()
                .filter_map(|row| {
                    let mut row = MobileHistoryRow::confirmed(row, address)?;
                    // Пока подтверждение вне окна, допуск к байтам для этой строки отсутствует.
                    row.received_attachments.clear();
                    if !ids.insert(row.id.clone()) {
                        return None;
                    }
                    snapshot
                        .rows
                        .last()
                        .is_none_or(|last| (&last.sent_at, &last.id) < (&row.sent_at, &row.id))
                        .then_some(row)
                })
                .collect::<Vec<_>>();
            if confirmed.is_ok() {
                let appended = rows
                    .iter()
                    .map(|row| row.id.as_str())
                    .collect::<HashSet<_>>();
                self.known_outgoing
                    .retain(|id| queued.contains(id) || appended.contains(id.as_str()));
            }
            rows.sort_unstable_by(|a, b| (&a.sent_at, &a.id).cmp(&(&b.sent_at, &b.id)));
            snapshot.rows.extend(rows);
        }
        snapshot.rows.extend(outbox.into_iter().filter_map(|entry| {
            let id = entry.snapshot.public_id.to_string();
            if !ids.insert(id.clone()) {
                return None;
            }
            Some(MobileHistoryRow {
                id,
                body: entry.snapshot.body.markdown()?.to_owned(),
                sent_at: String::new(),
                direction: MobileHistoryDirection::Outgoing,
                delivery: entry.status.into(),
                reactions: Vec::new(),
                received_attachments: Vec::new(),
                editable: false,
                updated_at: None,
            })
        }));
        snapshot
    }

    /// Обновляет полный снимок после события Core в текущей области.
    fn refresh(&mut self, status: MobileHistoryStatus, availability: MobileComposerAvailability) {
        let snapshot = self.snapshot(status, availability);
        self.publish(snapshot);
    }

    /// Показывает кэш только после проверки Core, затем загружает свежий хвост.
    async fn latest(&mut self) -> Result<HistoryWindow, OpenHistoryError> {
        self.composer.lock().unwrap().target = None;
        self.refresh(
            MobileHistoryStatus::Loading,
            MobileComposerAvailability::Checking,
        );
        let address = self.address.clone();
        let services = self.services.clone();
        let mut opening = services
            .source
            .open_latest_history(
                &services.sync,
                &address.owner,
                address.generation,
                address.scope,
            )
            .await?;
        self.media_access = opening.media_access();
        if self.window.is_none() {
            self.window = opening.cached.take();
            if self.window.is_some() {
                self.refresh(
                    MobileHistoryStatus::Loading,
                    MobileComposerAvailability::Checking,
                );
            }
        }
        opening.refresh().await
    }

    /// Расширяет окно. После 404 Core отличает исчезнувший маркер от отзыва разговора.
    async fn older(&self, id: i64) -> Result<HistoryWindow, OpenHistoryError> {
        let address = &self.address;
        let mut snapshot = self.updates.borrow().clone();
        snapshot.older = MobileHistoryOlder::Loading;
        self.publish(snapshot);
        self.services
            .source
            .load_older_history_rechecking_marker(
                &self.services.sync,
                &address.owner,
                address.generation,
                address.scope,
                id,
            )
            .await
    }

    /// Публикует снимок под проверкой поколения, чтобы запоздавший запрос не открыл старые строки.
    fn publish(&self, snapshot: MobileHistorySnapshot) {
        self.address.confirmed(&self.auth, || {
            self.updates.send_if_modified(|previous| {
                if *previous == snapshot {
                    return false;
                }
                *previous = snapshot;
                true
            });
        });
    }
}

#[cfg(test)]
mod tests;

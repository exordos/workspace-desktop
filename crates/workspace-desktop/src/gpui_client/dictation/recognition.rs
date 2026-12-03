//! Запускает локальное распознавание и передаёт композеру полные обновляемые снимки текста.
//! Сначала описаны события и управление сессией, затем поток захвата, распознавание и тесты.

use std::{
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use futures::channel::mpsc::UnboundedSender;
use uuid::Uuid;
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperContextParameters};

#[cfg(feature = "gigaam-dictation")]
use super::gigaam::{GigaAmModel, GigaAmStream};
use super::model::ModelKind;
use super::{
    LocalModelStore,
    audio::{AudioRing, AudioWindow, SAMPLE_RATE},
};
use crate::platform::microphone::{AudioBlock, MicrophoneError, MicrophoneSession};

const ROLLING_WINDOW_SECONDS: usize = 10;
const BUFFER_SECONDS: usize = 60;
const FIRST_SNAPSHOT_MILLISECONDS: usize = 1_200;
const STABLE_DELAY_SECONDS: usize = 2;
const INFERENCE_INTERVAL: Duration = Duration::from_millis(900);
const WORKER_POLL_INTERVAL: Duration = Duration::from_millis(80);
#[cfg(feature = "gigaam-dictation")]
const STREAMING_POLL_INTERVAL: Duration = Duration::from_millis(100);
const STOP_CAPTURE_GRACE: Duration = Duration::from_millis(300);

/// Полная версия текста, которую можно безопасно применить целиком к черновику.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TranscriptSnapshot {
    pub session_id: Uuid, // Идентификатор записи, к которой относится текст.
    pub revision: u64,    // Номер версии внутри записи, всегда растёт.
    pub text: String,     // Полный распознанный текст, включая слова из прошлых окон.
    pub is_final: bool,   // Истина у последнего снимка после остановки.
}

/// Событие локального распознавания, которое интерфейс получает без блокировки.
#[derive(Clone, Debug, PartialEq)]
pub enum RecognitionEvent {
    Listening,                    // Микрофон открыт, запись уже идёт.
    Level(f32),                   // RMS короткого аудиоблока, нормированный от 0 до 1.
    Snapshot(TranscriptSnapshot), // Полный текст; новая версия может исправить старые слова.
    Stopped,                      // Поток микрофона закрыт и рабочий поток завершён.
    Failed(RecognitionError),     // Запуск, захват или локальная модель завершились ошибкой.
}

/// Безопасное для интерфейса описание ошибки записи или распознавания.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RecognitionError {
    ModelUnavailable,           // Модель отсутствует или не прошла проверку целостности.
    ModelLoad,                  // Движок не смог открыть локальную модель.
    MicrophonePermissionDenied, // Система не разрешила приложению использовать микрофон.
    MicrophoneUnavailable,      // В системе не найдено устройство или его настройки.
    MicrophoneFailed,           // Системный аудиопоток завершился с прочей ошибкой.
    MicrophoneDisconnected,     // Отключилось устройство или изменились настройки потока.
    AudioCaptureOverloaded,     // Переполнилась очередь между захватом и рабочим потоком.
    AudioProcessingOverloaded,  // Распознавание не успело прочитать аудиобуфер до его перезаписи.
    Transcription,              // Локальная модель не смогла обработать аудио.
}

/// Команда рабочему потоку остановить запись или отменить её без финального распознавания.
enum SessionCommand {
    Stop(Instant), // Сохранить последнюю версию и отсчитать grace от действия пользователя.
    Cancel,        // Закрыть микрофон без последнего снимка.
}

/// Синхронизирует обработку аудиоблоков с точкой Stop/cancel.
#[derive(Default)]
struct CaptureBuffer {
    accepting: bool,         // Истина, пока callback может добавлять новые samples.
    ring: Option<AudioRing>, // Нормализованный аудиобуфер, записанный до cutoff.
}

/// Callback, который передаёт рабочему потоку один блок микрофона.
type AudioCallback = Box<dyn FnMut(u32, AudioBlock) + Send>;

/// Общая ячейка callback, используемая тестом для подачи блока после cutoff.
#[cfg(test)]
type SharedAudioCallback = Arc<Mutex<Option<AudioCallback>>>;

impl CaptureBuffer {
    /// Создаёт открытый буфер, готовый принять первые блоки микрофона.
    fn new() -> Self {
        Self {
            accepting: true,
            ring: None,
        }
    }
}

/// Управляет отдельной записью; команды остановки и отмены не ждут работы модели.
pub struct RecognitionSession {
    commands: Sender<SessionCommand>, // Канал неблокирующих команд для worker-потока.
    worker: Option<JoinHandle<()>>,   // Поток живёт столько же, сколько сессия или запись.
    cancelled: Arc<AtomicBool>,       // Отмечает уничтожение сессии до завершения модели.
    capture_enabled: Arc<AtomicBool>, // Останавливает системный callback сразу по команде UI.
    buffer: Arc<Mutex<CaptureBuffer>>, // Буфер позволяет зафиксировать точный cutoff аудио.
}

const MEMORY_SAVER_IDLE: Duration = Duration::from_secs(5 * 60);

/// Текущее состояние контекста модели для настроек профиля.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(in crate::gpui_client) enum ModelCacheStatus {
    #[default]
    Unloaded, // Контекст модели не занимает память.
    Warming,   // Контекст проверяется или загружается в фоне.
    Loaded,    // Контекст готов к записи, активных записей сейчас нет.
    Busy,      // Запись использует контекст или ожидает его безопасной выгрузки.
    Unloading, // Ссылка кэша снята, native-контекст освобождается вне UI-потока.
}

/// Загруженные веса и вычислительный контекст выбранной модели.
#[derive(Clone)]
enum LoadedModel {
    Whisper(Arc<WhisperContext>), // Контекст для повторного распознавания аудиоокон.
    #[cfg(feature = "gigaam-dictation")]
    GigaAm(Arc<GigaAmModel>), // Готовые ONNX-графы для нескольких записей.
}

/// Хранит контекст и правила его жизни между записями.
struct ModelCacheState {
    store: Option<LocalModelStore>, // Путь модели для последующего пользовательского запуска.
    context: Option<LoadedModel>,   // Сильная ссылка кэша, отдельно от ссылок активных записей.
    status: ModelCacheStatus,       // Последнее состояние, которое видит экран настроек.
    memory_saver: bool,             // Истина включает выгрузку после пяти минут простоя.
    active_sessions: usize,         // Число записей, которые ещё используют контекст.
    pending_unload: bool,           // Отложить снятие кэша до завершения последней записи.
    last_activity: Option<Instant>, // Момент последнего использования или завершения прогрева.
    manual_unload: bool, // Запрещает автоматический прогрев до следующего клика по микрофону.
    loading: bool,       // Истина, пока поток проверяет или создаёт native-контекст.
    generation: u64,     // Отбрасывает поздний результат после ручной выгрузки.
}

/// Синхронизирует кэш, потоки записи и уведомления интерфейса.
struct ModelCache {
    state: Mutex<ModelCacheState>, // Состояние коротко блокируется вокруг переходов.
    ready: Condvar,                // Будит записи, ожидающие уже начатую загрузку.
    status_listeners: Mutex<Vec<UnboundedSender<ModelCacheStatus>>>, // Будит GPUI при смене состояния.
    last_notified: Mutex<ModelCacheStatus>, // Не повторяет одинаковое состояние подписчикам.
}

/// Держит общий кэш выбранной модели до выхода процесса.
static MODEL_CACHE: OnceLock<Arc<ModelCache>> = OnceLock::new();

impl ModelCache {
    /// Создаёт незагруженный кэш с обычной политикой KeepWarm.
    fn new() -> Self {
        Self {
            state: Mutex::new(ModelCacheState {
                store: None,
                context: None,
                status: ModelCacheStatus::Unloaded,
                memory_saver: false,
                active_sessions: 0,
                pending_unload: false,
                last_activity: None,
                manual_unload: false,
                loading: false,
                generation: 0,
            }),
            ready: Condvar::new(),
            status_listeners: Mutex::new(Vec::new()),
            last_notified: Mutex::new(ModelCacheStatus::Unloaded),
        }
    }

    /// Добавляет наблюдателя, которому нужны изменения статуса модели.
    fn subscribe(&self) -> futures::channel::mpsc::UnboundedReceiver<ModelCacheStatus> {
        let (sender, receiver) = futures::channel::mpsc::unbounded();
        let status = self
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .status;
        let _ = sender.unbounded_send(status);
        self.status_listeners
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(sender);
        receiver
    }

    /// Рассылает новое состояние после снятия блокировки кэша.
    fn notify_status(&self, status: ModelCacheStatus) {
        let mut last_notified = self
            .last_notified
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if *last_notified == status {
            return;
        }
        *last_notified = status;
        drop(last_notified);
        let mut listeners = self
            .status_listeners
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        listeners.retain(|listener| listener.unbounded_send(status).is_ok());
    }
}

/// Возвращает кэш процесса и один раз запускает сторож таймера простоя.
fn model_cache() -> &'static Arc<ModelCache> {
    MODEL_CACHE.get_or_init(|| {
        let cache = Arc::new(ModelCache::new());
        let weak = Arc::downgrade(&cache);
        let _ = thread::Builder::new()
            .name("workspace-dictation-cache-idle".to_owned())
            .spawn(move || {
                loop {
                    thread::sleep(Duration::from_millis(250));
                    let Some(cache) = weak.upgrade() else {
                        break;
                    };
                    expire_idle_model(&cache, Instant::now());
                }
            });
        cache
    })
}

/// Возвращает последний статус, не читая модель с диска.
pub(in crate::gpui_client) fn model_cache_status() -> ModelCacheStatus {
    model_cache()
        .state
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .status
}

/// Подписывает интерфейс на переходы кэша, чтобы перерисовать экран без опроса таймером.
pub(in crate::gpui_client) fn subscribe_model_cache_status()
-> futures::channel::mpsc::UnboundedReceiver<ModelCacheStatus> {
    model_cache().subscribe()
}

/// Настраивает пятиминутное освобождение или постоянное хранение контекста.
pub(in crate::gpui_client) fn set_memory_saver(enabled: bool) {
    let cache = model_cache();
    let (store, should_warm, should_expire) = {
        let mut state = cache
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.memory_saver = enabled;
        let now = Instant::now();
        let should_expire = should_expire(&state, now);
        let should_warm = !enabled
            && state.context.is_none()
            && !state.loading
            && !state.manual_unload
            && state.store.is_some();
        (state.store.clone(), should_warm, should_expire)
    };
    if should_expire {
        unload_cached_model(cache, false);
    } else if should_warm && let Some(store) = store {
        warm_model_async(store);
    }
}

/// Снимает ссылку кэша и запрещает фоновый прогрев до следующего пользовательского запуска.
pub(in crate::gpui_client) fn unload_model_now() {
    unload_cached_model(model_cache(), true);
}

/// Регистрирует файл модели и запускает прогрев только при политике KeepWarm.
pub(super) fn install_model_cache(store: LocalModelStore, memory_saver: bool) {
    let cache = model_cache();
    {
        let mut state = cache
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.store = Some(store.clone());
        state.memory_saver = memory_saver;
    }
    if !memory_saver {
        warm_model_async(store);
    }
}

/// Загружает модель в фоне, если она уже установлена, не задерживая запуск окна.
pub(super) fn warm_model_async(store: LocalModelStore) {
    if !matches!(store.status(), super::ModelStatus::Ready(_)) {
        return;
    }
    let cache = model_cache();
    let generation = {
        let mut state = cache
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !background_warm_allowed(&state) {
            None
        } else {
            state.store = Some(store.clone());
            state.loading = true;
            state.generation = state.generation.wrapping_add(1);
            state.status = ModelCacheStatus::Warming;
            Some(state.generation)
        }
    };
    let Some(generation) = generation else {
        return;
    };
    cache.notify_status(ModelCacheStatus::Warming);
    let worker_cache = Arc::clone(cache);
    let warmup_id = Uuid::new_v4();
    let spawn_result = thread::Builder::new()
        .name("workspace-dictation-model-warmup".to_owned())
        .spawn(move || {
            let loaded = load_verified_context(&store, warmup_id, Instant::now());
            finish_model_load(&worker_cache, generation, loaded, false);
        });
    if spawn_result.is_err() {
        let mut state = cache
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.loading = false;
        state.status = ModelCacheStatus::Unloaded;
        cache.ready.notify_all();
        drop(state);
        cache.notify_status(ModelCacheStatus::Unloaded);
    }
}

/// Освобождает кэш после пяти минут бездействия, если запись не использует контекст.
fn expire_idle_model(cache: &Arc<ModelCache>, now: Instant) {
    if should_expire(
        &cache
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner()),
        now,
    ) {
        unload_cached_model(cache, false);
    }
}

/// Проверяет политику и прошедшее время без изменения состояния.
fn should_expire(state: &ModelCacheState, now: Instant) -> bool {
    state.memory_saver
        && state.active_sessions == 0
        && state.status == ModelCacheStatus::Loaded
        && state
            .last_activity
            .is_some_and(|last| now.saturating_duration_since(last) >= MEMORY_SAVER_IDLE)
}

/// Проверяет, можно ли начать автоматический прогрев без запроса пользователя.
fn background_warm_allowed(state: &ModelCacheState) -> bool {
    !state.manual_unload
        && !state.loading
        && state.context.is_none()
        && state.status != ModelCacheStatus::Unloading
}

/// Начинает новый отсчёт пятиминутного простоя от заданного монотонного времени.
fn mark_model_used(state: &mut ModelCacheState, now: Instant) {
    state.last_activity = Some(now);
}

/// Возобновляет кэш по явному запросу пользователя и снимает ручное подавление прогрева.
fn begin_user_use(state: &mut ModelCacheState, now: Instant) {
    state.manual_unload = false;
    state.pending_unload = false;
    mark_model_used(state, now);
}

/// Проверяет, не устарел ли результат загрузки после команды ручной выгрузки.
fn load_generation_is_current(state: &ModelCacheState, generation: u64) -> bool {
    state.generation == generation
}

/// Отменяет публикацию уже начатого прогрева и подавляет новые фоновые запуски.
fn invalidate_background_warm(state: &mut ModelCacheState) {
    state.manual_unload = true;
    state.generation = state.generation.wrapping_add(1);
}

/// Откладывает снятие ссылки кэша, пока хотя бы одна запись использует модель.
fn defer_unload_for_active_session(state: &mut ModelCacheState) -> bool {
    if state.active_sessions == 0 {
        return false;
    }
    state.pending_unload = true;
    state.status = ModelCacheStatus::Busy;
    true
}

/// Снимает кэш внутри блокировки, а native-контекст уничтожает отдельный поток.
fn unload_cached_model(cache: &Arc<ModelCache>, manual: bool) {
    let (context, status, generation) = {
        let mut state = cache
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if manual {
            invalidate_background_warm(&mut state);
        }
        if defer_unload_for_active_session(&mut state) {
            (None, state.status, state.generation)
        } else {
            let context = state.context.take();
            if context.is_some() || state.loading {
                state.status = ModelCacheStatus::Unloading;
                let generation = state.generation;
                drop(state);
                if let Some(context) = context {
                    drop_context_async(cache, context, generation);
                }
                cache.notify_status(ModelCacheStatus::Unloading);
                return;
            } else {
                state.status = ModelCacheStatus::Unloaded;
                (None, state.status, state.generation)
            }
        }
    };
    if let Some(context) = context {
        drop_context_async(cache, context, generation);
    }
    cache.notify_status(status);
}

/// Уничтожает native-контекст в отдельном потоке и сообщает окончание выгрузки.
fn drop_context_async(cache: &Arc<ModelCache>, context: LoadedModel, generation: u64) {
    let cache = Arc::clone(cache);
    let _ = thread::Builder::new()
        .name("workspace-dictation-model-unload".to_owned())
        .spawn(move || {
            drop(context);
            let (status, store_to_warm) = {
                let mut state = cache
                    .state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if state.generation == generation
                    && state.context.is_none()
                    && state.active_sessions == 0
                    && !state.loading
                {
                    state.status = ModelCacheStatus::Unloaded;
                    let store_to_warm = (!state.memory_saver && !state.manual_unload)
                        .then(|| state.store.clone())
                        .flatten();
                    (Some(state.status), store_to_warm)
                } else {
                    (None, None)
                }
            };
            if let Some(status) = status {
                cache.notify_status(status);
            }
            if let Some(store) = store_to_warm {
                warm_model_async(store);
            }
        });
}

/// Проверяет и загружает модель вне блокировки, чтобы другие команды управления не ждали.
fn load_verified_context(
    store: &LocalModelStore,
    session_id: Uuid,
    session_started: Instant,
) -> Result<LoadedModel, RecognitionError> {
    log::info!(
        "dictation session={session_id} state=model_verification_started elapsed_ms={}",
        session_started.elapsed().as_millis()
    );
    let verify_started = Instant::now();
    let verified_path = store
        .verify_installed()
        .map_err(|_| RecognitionError::ModelUnavailable)?;
    log::info!(
        "dictation session={session_id} state=model_verified elapsed_ms={} verify_ms={}",
        session_started.elapsed().as_millis(),
        verify_started.elapsed().as_millis()
    );

    let load_started = Instant::now();
    let kind = store.kind();
    let context = match kind {
        ModelKind::Whisper => {
            // Собственный журнал Whisper может вывести слова из диктовки и путь к модели.
            // Записываем только технические события из этого модуля.
            whisper_rs::install_logging_hooks();
            let path = verified_path.to_string_lossy();
            let context =
                WhisperContext::new_with_params(&*path, WhisperContextParameters::default())
                    .map_err(|_| RecognitionError::ModelLoad)?;
            LoadedModel::Whisper(Arc::new(context))
        }
        #[cfg(feature = "gigaam-dictation")]
        ModelKind::GigaAm => {
            let model =
                GigaAmModel::load(&verified_path).map_err(|_| RecognitionError::ModelLoad)?;
            LoadedModel::GigaAm(Arc::new(model))
        }
    };
    log::info!(
        "dictation session={session_id} state=model_loaded model={kind:?} elapsed_ms={} load_ms={}",
        session_started.elapsed().as_millis(),
        load_started.elapsed().as_millis()
    );
    Ok(context)
}

/// Публикует результат загрузки, отбрасывая его после ручной выгрузки.
fn finish_model_load(
    cache: &Arc<ModelCache>,
    generation: u64,
    loaded: Result<LoadedModel, RecognitionError>,
    user_session: bool,
) {
    let (discard, status, error) = {
        let mut state = cache
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        state.loading = false;
        let mut discard = None;
        let mut error = None;
        if !load_generation_is_current(&state, generation) {
            discard = loaded.ok();
        } else {
            match loaded {
                Ok(context) => {
                    state.context = Some(context);
                    state.status = ModelCacheStatus::Loaded;
                    mark_model_used(&mut state, Instant::now());
                    if user_session {
                        state.active_sessions += 1;
                        state.manual_unload = false;
                    }
                }
                Err(load_error) => {
                    state.status = ModelCacheStatus::Unloaded;
                    error = Some(load_error);
                }
            }
        }
        if state.context.is_none() && state.active_sessions == 0 && !state.loading {
            state.status = ModelCacheStatus::Unloaded;
        }
        let status = state.status;
        cache.ready.notify_all();
        (discard, status, error)
    };
    drop(discard);
    if let Some(error) = error {
        log::warn!("dictation model state=load_failed error={error:?}");
    }
    cache.notify_status(status);
}

/// Получает контекст для записи, выполняя проверку и загрузку максимум один раз одновременно.
fn load_model_context(
    store: &LocalModelStore,
    session_id: Uuid,
    session_started: Instant,
) -> Result<(LoadedModel, ModelContextLease), RecognitionError> {
    let cache = Arc::clone(model_cache());
    loop {
        let mut state = cache
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(context) = state.context.clone() {
            begin_user_use(&mut state, Instant::now());
            state.active_sessions += 1;
            state.status = ModelCacheStatus::Busy;
            drop(state);
            cache.notify_status(ModelCacheStatus::Busy);
            return Ok((context, ModelContextLease { cache }));
        }
        if state.loading {
            state = cache
                .ready
                .wait(state)
                .unwrap_or_else(|error| error.into_inner());
            drop(state);
            continue;
        }
        state.store = Some(store.clone());
        state.loading = true;
        state.generation = state.generation.wrapping_add(1);
        begin_user_use(&mut state, Instant::now());
        state.status = ModelCacheStatus::Warming;
        let generation = state.generation;
        drop(state);
        cache.notify_status(ModelCacheStatus::Warming);

        let loaded = load_verified_context(store, session_id, session_started);
        let (context, status, error, discarded) = {
            let mut state = cache
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.loading = false;
            let mut discarded = None;
            let mut error = None;
            let context = if load_generation_is_current(&state, generation) {
                match loaded {
                    Ok(context) => {
                        state.context = Some(context.clone());
                        state.active_sessions += 1;
                        state.status = ModelCacheStatus::Busy;
                        mark_model_used(&mut state, Instant::now());
                        Some(context)
                    }
                    Err(load_error) => {
                        error = Some(load_error);
                        state.status = ModelCacheStatus::Unloaded;
                        None
                    }
                }
            } else {
                discarded = loaded.ok();
                state.status = ModelCacheStatus::Unloaded;
                None
            };
            cache.ready.notify_all();
            (context, state.status, error, discarded)
        };
        drop(discarded);
        cache.notify_status(status);
        if let Some(error) = error {
            return Err(error);
        }
        if let Some(context) = context {
            return Ok((context, ModelContextLease { cache }));
        }
    }
}

/// Уменьшает число активных записей и начинает отсчёт простоя после последней.
struct ModelContextLease {
    cache: Arc<ModelCache>, // Кэш живёт, пока сессия использует native-контекст.
}

impl Drop for ModelContextLease {
    /// Снимает отметку активной записи без уничтожения модели под блокировкой.
    fn drop(&mut self) {
        let cache = &self.cache;
        let status = {
            let mut state = cache
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.active_sessions = state.active_sessions.saturating_sub(1);
            mark_model_used(&mut state, Instant::now());
            if state.active_sessions == 0 && state.pending_unload {
                state.pending_unload = false;
                let context = state.context.take();
                state.status = if context.is_some() {
                    ModelCacheStatus::Unloading
                } else {
                    ModelCacheStatus::Unloaded
                };
                let status = state.status;
                let generation = state.generation;
                drop(state);
                if let Some(context) = context {
                    drop_context_async(cache, context, generation);
                }
                cache.notify_status(status);
                return;
            } else if state.active_sessions == 0 && state.context.is_none() && !state.loading {
                state.status = ModelCacheStatus::Unloaded;
            } else if state.context.is_some() {
                state.status = if state.active_sessions == 0 {
                    ModelCacheStatus::Loaded
                } else {
                    ModelCacheStatus::Busy
                };
            }
            state.status
        };
        cache.notify_status(status);
    }
}

#[cfg(test)]
mod model_cache_tests {
    use super::*;

    /// Создаёт загруженное состояние с заданным временем последнего использования.
    fn loaded_state(last_activity: Instant) -> ModelCacheState {
        ModelCacheState {
            store: None,
            context: None,
            status: ModelCacheStatus::Loaded,
            memory_saver: true,
            active_sessions: 0,
            pending_unload: false,
            last_activity: Some(last_activity),
            manual_unload: false,
            loading: false,
            generation: 4,
        }
    }

    /// Автовыгрузка срабатывает через пять минут и не включается в режиме KeepWarm.
    #[test]
    fn economy_memory_expires_at_five_minutes() {
        let now = Instant::now();
        let mut state = loaded_state(now);

        assert!(!should_expire(
            &state,
            now + MEMORY_SAVER_IDLE - Duration::from_millis(1)
        ));
        assert!(should_expire(&state, now + MEMORY_SAVER_IDLE));
        state.memory_saver = false;
        assert!(!should_expire(&state, now + MEMORY_SAVER_IDLE * 2));
    }

    /// Новое использование обнуляет отсчёт, а активная запись блокирует выгрузку.
    #[test]
    fn activity_resets_idle_timer_and_active_session_blocks_expiry() {
        let now = Instant::now();
        let mut state = loaded_state(now);
        let used_again = now + Duration::from_secs(2 * 60);
        mark_model_used(&mut state, used_again);

        assert!(!should_expire(&state, now + Duration::from_secs(6 * 60)));
        assert!(should_expire(&state, now + Duration::from_secs(7 * 60)));
        state.active_sessions = 1;
        assert!(!should_expire(&state, now + Duration::from_secs(60 * 60)));
    }

    /// Ручная выгрузка отменяет поздний прогрев, а следующий voice use разрешает загрузку.
    #[test]
    fn manual_unload_suppresses_late_warmup_until_user_use() {
        let now = Instant::now();
        let mut state = loaded_state(now);
        state.status = ModelCacheStatus::Warming;
        state.loading = true;
        let stale_generation = state.generation;

        invalidate_background_warm(&mut state);
        assert!(!background_warm_allowed(&state));
        assert!(!load_generation_is_current(&state, stale_generation));

        state.loading = false;
        state.status = ModelCacheStatus::Unloaded;
        begin_user_use(&mut state, now + Duration::from_secs(7 * 60));
        assert!(background_warm_allowed(&state));
    }

    /// Выгрузка во время записи остаётся отложенной до освобождения последней сессии.
    #[test]
    fn manual_unload_waits_for_active_session() {
        let now = Instant::now();
        let mut state = loaded_state(now);
        state.active_sessions = 1;

        assert!(defer_unload_for_active_session(&mut state));
        assert!(state.pending_unload);
        assert_eq!(state.status, ModelCacheStatus::Busy);
        assert_eq!(state.active_sessions, 1);

        state.active_sessions = 0;
        assert!(state.pending_unload);
    }
}

impl RecognitionSession {
    /// Запускает проверку модели, микрофон и распознавание в отдельном системном потоке.
    pub(in crate::gpui_client) fn start(
        store: LocalModelStore,
        session_id: Uuid,
    ) -> std::io::Result<(
        Self,
        futures::channel::mpsc::UnboundedReceiver<RecognitionEvent>,
    )> {
        let (events_tx, events_rx) = futures::channel::mpsc::unbounded();
        let (commands, commands_rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let capture_enabled = Arc::new(AtomicBool::new(true));
        let buffer = Arc::new(Mutex::new(CaptureBuffer::new()));
        let worker_cancelled = cancelled.clone();
        let worker_capture_enabled = capture_enabled.clone();
        let worker_buffer = buffer.clone();
        let worker_events = events_tx.clone();
        let session_started = Instant::now();
        log::info!("dictation session={session_id} state=worker_start_requested elapsed_ms=0");
        let worker = thread::Builder::new()
            .name("workspace-local-dictation".to_owned())
            .spawn(move || {
                let capture_factory = SystemCaptureFactory;
                let model_loader = CachedModelLoader;
                run_session(
                    store,
                    session_id,
                    commands_rx,
                    worker_events,
                    worker_cancelled,
                    worker_capture_enabled,
                    worker_buffer,
                    session_started,
                    &capture_factory,
                    &model_loader,
                )
            })?;

        Ok((
            Self {
                commands,
                worker: Some(worker),
                cancelled,
                capture_enabled,
                buffer,
            },
            events_rx,
        ))
    }

    /// Запускает тестовую запись с fake-захватом, чтобы UI-тест не открывал системный микрофон.
    #[cfg(all(test, feature = "gpui-test"))]
    pub(in crate::gpui_client) fn start_fake_for_ui_test(
        session_id: Uuid,
    ) -> std::io::Result<(
        Self,
        futures::channel::mpsc::UnboundedReceiver<RecognitionEvent>,
    )> {
        let (events_tx, events_rx) = futures::channel::mpsc::unbounded();
        let (commands, commands_rx) = mpsc::channel();
        let cancelled = Arc::new(AtomicBool::new(false));
        let capture_enabled = Arc::new(AtomicBool::new(true));
        let buffer = Arc::new(Mutex::new(CaptureBuffer::new()));
        let worker_cancelled = cancelled.clone();
        let worker_capture_enabled = capture_enabled.clone();
        let worker_buffer = buffer.clone();
        let worker_events = events_tx.clone();
        let worker = thread::Builder::new()
            .name("workspace-fake-dictation".to_owned())
            .spawn(move || {
                let capture = UiFakeCaptureFactory;
                let mut transcriber = UiFakeTranscriber;
                run_recognition_loop(
                    session_id,
                    commands_rx,
                    worker_events,
                    worker_cancelled,
                    &capture,
                    &mut transcriber,
                    Instant::now(),
                    worker_capture_enabled,
                    worker_buffer,
                );
            })?;
        Ok((
            Self {
                commands,
                worker: Some(worker),
                cancelled,
                capture_enabled,
                buffer,
            },
            events_rx,
        ))
    }

    /// Просит рабочий поток закрыть микрофон и выдать финальный снимок.
    pub fn stop(&self) {
        let requested_at = Instant::now();
        let _ = self.commands.send(SessionCommand::Stop(requested_at));
        // Таймер закрывает системный callback, даже если модель ещё распознаёт звук.
        let timer = schedule_capture_cutoff(self.capture_enabled.clone(), requested_at);
        if timer.is_err() {
            self.capture_enabled.store(false, Ordering::Release);
        }
    }

    /// Прерывает запись без финального распознавания; текущий текст остаётся у композера.
    pub fn cancel(&self) {
        self.close_capture();
        self.cancelled.store(true, Ordering::Release);
        let _ = self.commands.send(SessionCommand::Cancel);
    }

    /// Запирает аудиобуфер в точке команды, чтобы следующий decode видел только прежние samples.
    fn close_capture(&self) {
        close_capture(&self.buffer, &self.capture_enabled);
    }
}

/// Останавливает новые системные блоки по таймеру, не ожидая распознавания.
fn schedule_capture_cutoff(
    capture_enabled: Arc<AtomicBool>,
    requested_at: Instant,
) -> std::io::Result<JoinHandle<()>> {
    let cutoff = requested_at + STOP_CAPTURE_GRACE;
    thread::Builder::new()
        .name("workspace-dictation-stop-cutoff".to_owned())
        .spawn(move || {
            thread::sleep(cutoff.saturating_duration_since(Instant::now()));
            capture_enabled.store(false, Ordering::Release);
        })
}

/// Fake-захват для проверки кнопки диктовки в окне без доступа к системному микрофону.
#[cfg(all(test, feature = "gpui-test"))]
struct UiFakeCaptureFactory;

#[cfg(all(test, feature = "gpui-test"))]
impl CaptureFactory for UiFakeCaptureFactory {
    /// Передаёт достаточно тестового аудио для короткого прохода и остаётся управляемым командой.
    fn start(
        &self,
        _session_id: Uuid,
        _session_started: Instant,
        mut on_audio: AudioCallback,
        _capture_enabled: Arc<AtomicBool>,
    ) -> Result<Box<dyn CaptureHandle>, MicrophoneError> {
        on_audio(
            SAMPLE_RATE,
            AudioBlock {
                samples: vec![0.1; SAMPLE_RATE as usize * 3],
                rms_level: 0.1,
            },
        );
        Ok(Box::new(UiFakeCaptureHandle))
    }
}

/// Fake-захват не может сообщить системную ошибку.
#[cfg(all(test, feature = "gpui-test"))]
struct UiFakeCaptureHandle;

#[cfg(all(test, feature = "gpui-test"))]
impl CaptureHandle for UiFakeCaptureHandle {
    /// Тестовая дорожка всегда исправна.
    fn try_error(&self) -> Option<MicrophoneError> {
        None
    }

    /// Тестовый источник не держит системные ресурсы.
    fn stop(&mut self) {}
}

/// Возвращает небольшой текст для прохождения событий записи в UI-тесте.
#[cfg(all(test, feature = "gpui-test"))]
struct UiFakeTranscriber;

#[cfg(all(test, feature = "gpui-test"))]
impl Transcriber for UiFakeTranscriber {
    /// Имитирует успешный проход без Whisper или реального аудиоустройства.
    fn transcribe(&mut self, samples: &[f32]) -> Result<Vec<TimedSegment>, RecognitionError> {
        Ok(vec![TimedSegment {
            start: 0,
            end: samples.len() as u64,
            text: "Тестовая запись".to_owned(),
        }])
    }
}

/// Фиксирует cutoff под той же блокировкой, которую использует аудиопоток.
fn close_capture(buffer: &Mutex<CaptureBuffer>, capture_enabled: &AtomicBool) {
    let mut buffer = buffer.lock().unwrap_or_else(|error| error.into_inner());
    buffer.accepting = false;
    capture_enabled.store(false, Ordering::Release);
}

impl Drop for RecognitionSession {
    /// Отправляет отмену без ожидания модели и без блокировки интерфейса.
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Release);
        self.close_capture();
        let _ = self.commands.send(SessionCommand::Cancel);
        // Не присоединяем поток здесь: завершение модели не должно задерживать GPUI.
        drop(self.worker.take());
    }
}

/// Сначала запускает микрофон, затем загружает модель и обрабатывает сохранённый звук.
// Явные зависимости нужны для подмены захвата и загрузчика в задержанных тестах.
#[allow(clippy::too_many_arguments)]
fn run_session(
    store: LocalModelStore,
    session_id: Uuid,
    commands: Receiver<SessionCommand>,
    events: UnboundedSender<RecognitionEvent>,
    cancelled: Arc<AtomicBool>,
    capture_enabled: Arc<AtomicBool>,
    buffer: Arc<Mutex<CaptureBuffer>>,
    session_started: Instant,
    capture_factory: &dyn CaptureFactory,
    model_loader: &dyn ModelLoader,
) {
    if startup_cancelled(&commands, &cancelled) {
        log::debug!("dictation session={session_id} state=cancelled_before_capture");
        send_event(&events, RecognitionEvent::Stopped);
        return;
    }
    let mut capture = match start_capture(
        session_id,
        session_started,
        &events,
        capture_factory,
        capture_enabled.clone(),
        buffer.clone(),
    ) {
        Ok(capture) => capture,
        Err(error) => {
            if error == MicrophoneError::Cancelled {
                send_event(&events, RecognitionEvent::Stopped);
                return;
            }
            let mapped = recognition_microphone_error(error);
            log::warn!(
                "dictation session={session_id} state=microphone_start_failed cause={error:?} error={mapped:?}"
            );
            send_event(&events, RecognitionEvent::Failed(mapped));
            return;
        }
    };

    let model_load_started = Instant::now();
    let mut transcriber = match model_loader.load(&store, session_id, session_started) {
        Ok(transcriber) => transcriber,
        Err(error) => {
            capture.stop();
            if cancelled.load(Ordering::Acquire) {
                send_event(&events, RecognitionEvent::Stopped);
                return;
            }
            log::warn!("dictation session={session_id} state=model_load_failed");
            send_event(&events, RecognitionEvent::Failed(error));
            return;
        }
    };
    log::info!(
        "dictation session={session_id} state=model_ready elapsed_ms={} model_setup_ms={}",
        session_started.elapsed().as_millis(),
        model_load_started.elapsed().as_millis(),
    );
    if cancelled.load(Ordering::Acquire) {
        capture.stop();
        send_event(&events, RecognitionEvent::Stopped);
        return;
    }
    if report_capture_failure(
        capture.as_ref(),
        &events,
        session_id,
        session_started,
        "warmup",
    ) {
        capture.stop();
        return;
    }
    let warmup_buffer_start = buffer
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .ring
        .as_ref()
        .map_or(0, AudioRing::start_sample);
    if warmup_buffer_start > 0 {
        capture.stop();
        log::error!(
            "dictation session={session_id} state=warmup_audio_buffer_overflow elapsed_ms={} dropped_samples={warmup_buffer_start}",
            session_started.elapsed().as_millis()
        );
        send_event(
            &events,
            RecognitionEvent::Failed(RecognitionError::AudioProcessingOverloaded),
        );
        return;
    }
    run_capture_loop(
        session_id,
        commands,
        events,
        cancelled,
        capture,
        transcriber.decoder(session_id),
        session_started,
        capture_enabled,
        buffer,
    );
}

/// Пропускает открытие модели или микрофона, если сессию закрыли во время запуска.
fn startup_cancelled(commands: &Receiver<SessionCommand>, cancelled: &AtomicBool) -> bool {
    if cancelled.load(Ordering::Acquire) {
        return true;
    }
    match commands.try_recv() {
        Ok(SessionCommand::Cancel | SessionCommand::Stop(_))
        | Err(mpsc::TryRecvError::Disconnected) => true,
        Err(mpsc::TryRecvError::Empty) => false,
    }
}

/// Открывает источник, записывает аудиоблоки в буфер и сообщает момент готовности микрофона.
#[allow(clippy::too_many_arguments)]
fn start_capture(
    session_id: Uuid,
    session_started: Instant,
    events: &UnboundedSender<RecognitionEvent>,
    capture_factory: &dyn CaptureFactory,
    capture_enabled: Arc<AtomicBool>,
    buffer: Arc<Mutex<CaptureBuffer>>,
) -> Result<Box<dyn CaptureHandle>, MicrophoneError> {
    let callback_buffer = buffer;
    let callback_events = events.clone();
    let levels_enabled = Arc::new(AtomicBool::new(false));
    let callback_levels_enabled = levels_enabled.clone();
    let first_callback_seen = Arc::new(AtomicBool::new(false));
    let callback_first_seen = first_callback_seen.clone();
    let mut last_level = Instant::now();
    let mut capture = capture_factory.start(
        session_id,
        session_started,
        Box::new(move |sample_rate, block| {
            let mut buffer = callback_buffer
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if !buffer.accepting {
                return;
            }
            buffer
                .ring
                .get_or_insert_with(|| AudioRing::new(sample_rate))
                .push_mono(&block.samples);
            drop(buffer);
            if !callback_first_seen.swap(true, Ordering::AcqRel) {
                log::info!(
                    "dictation session={session_id} state=first_audio_callback elapsed_ms={} sample_rate_hz={sample_rate} samples={}",
                    session_started.elapsed().as_millis(),
                    block.samples.len(),
                );
            }
            if callback_levels_enabled.load(Ordering::Acquire)
                && last_level.elapsed() >= Duration::from_millis(60)
            {
                last_level = Instant::now();
                let _ = send_event(&callback_events, RecognitionEvent::Level(block.rms_level));
            }
        }),
        capture_enabled.clone(),
    )?;
    if !capture_enabled.load(Ordering::Acquire) {
        capture.stop();
        return Err(MicrophoneError::Cancelled);
    }
    log::info!(
        "dictation session={session_id} state=listening elapsed_ms={}",
        session_started.elapsed().as_millis()
    );
    send_event(events, RecognitionEvent::Listening);
    levels_enabled.store(true, Ordering::Release);
    Ok(capture)
}

/// Запускает тестовый или системный захват и переходит к циклу распознавания.
// Аргументы оставлены отдельными, чтобы тесты могли менять источник, модель и каналы.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn run_recognition_loop(
    session_id: Uuid,
    commands: Receiver<SessionCommand>,
    events: UnboundedSender<RecognitionEvent>,
    cancelled: Arc<AtomicBool>,
    capture_factory: &dyn CaptureFactory,
    transcriber: &mut dyn Transcriber,
    session_started: Instant,
    capture_enabled: Arc<AtomicBool>,
    buffer: Arc<Mutex<CaptureBuffer>>,
) {
    let capture = match start_capture(
        session_id,
        session_started,
        &events,
        capture_factory,
        capture_enabled.clone(),
        buffer.clone(),
    ) {
        Ok(capture) => capture,
        Err(error) => {
            if error == MicrophoneError::Cancelled {
                send_event(&events, RecognitionEvent::Stopped);
                return;
            }
            let mapped = recognition_microphone_error(error);
            log::warn!(
                "dictation session={session_id} state=microphone_start_failed cause={error:?} error={mapped:?}"
            );
            send_event(&events, RecognitionEvent::Failed(mapped));
            return;
        }
    };

    run_capture_loop(
        session_id,
        commands,
        events,
        cancelled,
        capture,
        CaptureDecoder::windowed(session_id, transcriber),
        session_started,
        capture_enabled,
        buffer,
    );
}

/// Обрабатывает сохранённый и новый звук, пока capture владеет микрофоном.
// Аргументы разделены для точечных fake-захватов и таймингов.
#[allow(clippy::too_many_arguments)]
fn run_capture_loop(
    session_id: Uuid,
    commands: Receiver<SessionCommand>,
    events: UnboundedSender<RecognitionEvent>,
    cancelled: Arc<AtomicBool>,
    mut capture: Box<dyn CaptureHandle>,
    mut decoder: CaptureDecoder<'_>,
    session_started: Instant,
    capture_enabled: Arc<AtomicBool>,
    buffer: Arc<Mutex<CaptureBuffer>>,
) {
    let (poll_interval, inference_interval) = decoder.intervals();
    let mut first_inference = true;
    let mut has_emitted_text = false;
    let mut last_inference = Instant::now();
    let mut processed_until = 0_u64; // Последняя позиция аудио, переданная модели независимо от текста.
    let mut stop = false;
    let mut stop_requested_at = None;
    let mut failed = false;
    let mut cancelled_session = false;
    while !stop && !failed && !cancelled_session && !cancelled.load(Ordering::Acquire) {
        if events.is_closed() {
            cancelled_session = true;
            log::debug!("dictation session={session_id} state=receiver_closed");
            break;
        }
        match commands.recv_timeout(poll_interval) {
            Ok(SessionCommand::Stop(requested_at)) => {
                stop = true;
                stop_requested_at = Some(requested_at);
                log::info!(
                    "dictation session={session_id} state=stop_requested elapsed_ms={} queue_ms={}",
                    requested_at
                        .saturating_duration_since(session_started)
                        .as_millis(),
                    requested_at.elapsed().as_millis(),
                );
            }
            Err(RecvTimeoutError::Disconnected) => {
                stop = true;
                stop_requested_at = Some(Instant::now());
            }
            Ok(SessionCommand::Cancel) => {
                cancelled_session = true;
                log::debug!("dictation session={session_id} state=cancel_requested");
            }
            Err(RecvTimeoutError::Timeout) => {}
        }
        if cancelled_session || cancelled.load(Ordering::Acquire) {
            break;
        }
        if report_capture_failure(
            capture.as_ref(),
            &events,
            session_id,
            session_started,
            "recording",
        ) {
            failed = true;
            break;
        }
        if stop {
            break;
        }
        if !first_inference && last_inference.elapsed() < inference_interval {
            continue;
        }
        let pass = if first_inference {
            DecodePass::First
        } else {
            DecodePass::Continue
        };
        let window = match decoder.audio_for_pass(&buffer, pass, processed_until) {
            Ok(Some(window)) => window,
            Ok(None) => continue,
            Err(start_sample) => {
                log::error!(
                    "dictation session={session_id} state=audio_buffer_overflow start_sample={start_sample} processed_until={processed_until}"
                );
                send_event(
                    &events,
                    RecognitionEvent::Failed(RecognitionError::AudioProcessingOverloaded),
                );
                failed = true;
                break;
            }
        };
        last_inference = Instant::now();
        let level = if first_inference {
            log::Level::Info
        } else {
            log::Level::Debug
        };
        let audio_ms = window.samples.len() as u64 * 1000 / SAMPLE_RATE as u64;
        log::log!(
            level,
            "dictation session={session_id} state=inference_started elapsed_ms={} audio_ms={audio_ms}",
            session_started.elapsed().as_millis(),
        );
        first_inference = false;
        let result = decoder.decode(&window, false, &cancelled);
        if cancelled.load(Ordering::Acquire) {
            cancelled_session = true;
            continue;
        }
        match result {
            Ok(DecodedAudio { snapshot, segments }) => {
                log::log!(
                    level,
                    "dictation session={session_id} state=rolling_inference_complete elapsed_ms={} inference_ms={} audio_ms={audio_ms} segments={segments} has_text={}",
                    session_started.elapsed().as_millis(),
                    last_inference.elapsed().as_millis(),
                    snapshot
                        .as_ref()
                        .is_some_and(|snapshot| !snapshot.text.is_empty())
                );
                processed_until = window
                    .start_sample
                    .saturating_add(window.samples.len() as u64);
                if let Some(snapshot) = snapshot {
                    if !has_emitted_text && !snapshot.text.is_empty() {
                        has_emitted_text = true;
                        log::info!(
                            "dictation session={session_id} state=first_text_snapshot elapsed_ms={} revision={}",
                            session_started.elapsed().as_millis(),
                            snapshot.revision,
                        );
                    }
                    send_event(&events, RecognitionEvent::Snapshot(snapshot));
                }
            }
            Err(error) => {
                log::warn!(
                    "dictation session={session_id} state=rolling_inference_failed elapsed_ms={} inference_ms={}",
                    session_started.elapsed().as_millis(),
                    last_inference.elapsed().as_millis()
                );
                send_event(&events, RecognitionEvent::Failed(error));
                failed = true;
            }
        }
    }

    if stop && !cancelled_session && !cancelled.load(Ordering::Acquire) && !failed {
        if !wait_for_stop_grace(
            &commands,
            &cancelled,
            stop_requested_at.unwrap_or_else(Instant::now),
        ) {
            cancelled_session = true;
        }
    }
    if stop && !cancelled_session && !cancelled.load(Ordering::Acquire) && !failed {
        // Закрываем источник и вычитываем очередь, пока callback ещё может записать её хвост.
        capture_enabled.store(false, Ordering::Release);
        capture.stop();
        close_capture(&buffer, &capture_enabled);
        if cancelled.load(Ordering::Acquire) {
            cancelled_session = true;
        } else if report_capture_failure(
            capture.as_ref(),
            &events,
            session_id,
            session_started,
            "cutoff",
        ) {
            failed = true;
        } else {
            match decoder.audio_for_pass(&buffer, DecodePass::Final, processed_until) {
                Ok(Some(window)) => {
                    let inference_started = Instant::now();
                    let audio_ms = window.samples.len() as u64 * 1000 / SAMPLE_RATE as u64;
                    log::info!(
                        "dictation session={session_id} state=final_inference_started elapsed_ms={} audio_ms={audio_ms}",
                        session_started.elapsed().as_millis()
                    );
                    let result = decoder.decode(&window, true, &cancelled);
                    if cancelled.load(Ordering::Acquire) {
                        cancelled_session = true;
                    } else {
                        match result {
                            Ok(DecodedAudio { snapshot, segments }) => {
                                if let Some(snapshot) = snapshot {
                                    log::info!(
                                        "dictation session={session_id} state=final_inference_complete elapsed_ms={} inference_ms={} audio_ms={audio_ms} segments={segments} has_text={}",
                                        session_started.elapsed().as_millis(),
                                        inference_started.elapsed().as_millis(),
                                        !snapshot.text.is_empty(),
                                    );
                                    send_event(&events, RecognitionEvent::Snapshot(snapshot));
                                }
                            }
                            Err(error) => {
                                log::warn!(
                                    "dictation session={session_id} state=final_inference_failed"
                                );
                                send_event(&events, RecognitionEvent::Failed(error));
                                failed = true;
                            }
                        }
                    }
                }
                Ok(None) => unreachable!("при остановке распознаватель получает последний проход"),
                Err(start_sample) => {
                    log::error!(
                        "dictation session={session_id} state=audio_buffer_overflow_before_final_decode start_sample={start_sample} processed_until={processed_until}"
                    );
                    send_event(
                        &events,
                        RecognitionEvent::Failed(RecognitionError::AudioProcessingOverloaded),
                    );
                    failed = true;
                }
            }
        }
    } else {
        // Отмена и ошибки закрывают источник сразу, без финального распознавания.
        close_capture(&buffer, &capture_enabled);
        capture.stop();
    }
    let end_state = if failed {
        "failed"
    } else if stop && !cancelled_session && !cancelled.load(Ordering::Acquire) {
        "stopped"
    } else {
        "cancelled"
    };
    log::info!(
        "dictation session={session_id} state={end_state} elapsed_ms={}",
        session_started.elapsed().as_millis()
    );
    send_event(&events, RecognitionEvent::Stopped);
}

/// Оставляет микрофон открытым после Stop, позволяя завершиться хвосту callback.
/// Возвращает false, если отмена пришла во время grace period.
fn wait_for_stop_grace(
    commands: &Receiver<SessionCommand>,
    cancelled: &AtomicBool,
    requested_at: Instant,
) -> bool {
    let deadline = requested_at + STOP_CAPTURE_GRACE;
    while Instant::now() < deadline {
        if cancelled.load(Ordering::Acquire) {
            return false;
        }
        match commands.recv_timeout(
            deadline
                .saturating_duration_since(Instant::now())
                .min(WORKER_POLL_INTERVAL),
        ) {
            Ok(SessionCommand::Cancel) | Err(RecvTimeoutError::Disconnected) => return false,
            Ok(SessionCommand::Stop(_)) | Err(RecvTimeoutError::Timeout) => {}
        }
    }
    !cancelled.load(Ordering::Acquire)
}

/// Передаёт ошибку захвата и записывает системную причину отдельно от переполнения буфера модели.
fn report_capture_failure(
    capture: &dyn CaptureHandle,
    events: &UnboundedSender<RecognitionEvent>,
    session_id: Uuid,
    session_started: Instant,
    phase: &'static str,
) -> bool {
    let Some(error) = capture.try_error() else {
        return false;
    };
    let mapped = recognition_microphone_error(error);
    log::warn!(
        "dictation session={session_id} state=microphone_failed phase={phase} elapsed_ms={} cause={error:?} error={mapped:?}",
        session_started.elapsed().as_millis(),
    );
    send_event(events, RecognitionEvent::Failed(mapped));
    true
}

/// Переводит низкоуровневую причину захвата в стабильную ошибку для композера.
fn recognition_microphone_error(error: MicrophoneError) -> RecognitionError {
    match error {
        MicrophoneError::PermissionDenied => RecognitionError::MicrophonePermissionDenied,
        MicrophoneError::NoInputDevice | MicrophoneError::ReadInputConfig => {
            RecognitionError::MicrophoneUnavailable
        }
        MicrophoneError::DeviceUnavailable | MicrophoneError::StreamInvalidated => {
            RecognitionError::MicrophoneDisconnected
        }
        MicrophoneError::QueueFull => RecognitionError::AudioCaptureOverloaded,
        MicrophoneError::UnsupportedFormat
        | MicrophoneError::StreamFailed
        | MicrophoneError::Cancelled => RecognitionError::MicrophoneFailed,
    }
}

/// Отправляет событие и сообщает, что получатель ещё принимает обновления.
fn send_event(events: &UnboundedSender<RecognitionEvent>, event: RecognitionEvent) -> bool {
    events.unbounded_send(event).is_ok()
}

/// Один сегмент Whisper с временными границами относительно текущего аудиоокна.
#[derive(Clone, Debug, Eq, PartialEq)]
struct TimedSegment {
    start: u64,   // Начало сегмента в образцах от начала текущего окна.
    end: u64,     // Конец сегмента в образцах от начала текущего окна.
    text: String, // Текст сегмента модели.
}

/// Выполняет распознавание и превращает результат Whisper в безопасные временные сегменты.
trait Transcriber {
    /// Распознаёт один монофонический фрагмент с частотой 16 кГц.
    fn transcribe(&mut self, samples: &[f32]) -> Result<Vec<TimedSegment>, RecognitionError>;
}

/// Модель использует только новые образцы и возвращает полный текст записи.
#[cfg(feature = "gigaam-dictation")]
trait StreamingTranscriber {
    /// Добавляет очередной блок моноаудио с частотой 16 кГц.
    fn push(&mut self, samples: &[f32]) -> Result<&str, RecognitionError>;

    /// После подачи последних образцов завершает накопленный текст.
    fn finish(&mut self) -> Result<&str, RecognitionError>;
}

/// Удерживает модель в кэше, пока запись использует потоковый контекст.
#[cfg(feature = "gigaam-dictation")]
struct GigaAmTranscriber {
    stream: GigaAmStream,      // Состояние кодировщика и декодера для одной записи.
    _lease: ModelContextLease, // Не даёт выгрузить активную модель.
}

#[cfg(feature = "gigaam-dictation")]
impl StreamingTranscriber for GigaAmTranscriber {
    /// Передаёт потоковому движку только новые образцы.
    fn push(&mut self, samples: &[f32]) -> Result<&str, RecognitionError> {
        self.stream
            .push(samples)
            .map_err(|_| RecognitionError::Transcription)
    }

    /// Получает оставшийся текст из состояния движка.
    fn finish(&mut self) -> Result<&str, RecognitionError> {
        self.stream
            .finish()
            .map_err(|_| RecognitionError::Transcription)
    }
}

/// Держит выбранный при запуске распознаватель до завершения записи.
enum SessionTranscriber {
    Windowed(Box<dyn Transcriber>), // Whisper обрабатывает перекрывающиеся окна.
    #[cfg(feature = "gigaam-dictation")]
    Streaming(Box<dyn StreamingTranscriber>), // GigaAM обрабатывает каждый фрагмент один раз.
}

impl SessionTranscriber {
    /// Добавляет к модели состояние, нужное для публикации снимков текущей записи.
    fn decoder(&mut self, session_id: Uuid) -> CaptureDecoder<'_> {
        match self {
            Self::Windowed(transcriber) => {
                CaptureDecoder::windowed(session_id, transcriber.as_mut())
            }
            #[cfg(feature = "gigaam-dictation")]
            Self::Streaming(transcriber) => CaptureDecoder::Streaming {
                transcriber: transcriber.as_mut(),
                session_id,
                revision: 0,
                last_text: String::new(),
            },
        }
    }
}

/// Выбирает аудио для первого, повторного или последнего прохода.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DecodePass {
    First,    // Первый проход может прочитать звук, записанный при загрузке модели.
    Continue, // Регулярный проход до остановки.
    Final,    // Последний проход после вычитывания очереди микрофона.
}

/// Хранит стратегию чтения звука и подготовки снимков для выбранной модели.
enum CaptureDecoder<'a> {
    Windowed {
        transcriber: &'a mut dyn Transcriber, // Модель для одного полного окна.
        assembler: TranscriptAssembler, // Склеивает окна и исправляет последнее предположение.
    },
    #[cfg(feature = "gigaam-dictation")]
    Streaming {
        transcriber: &'a mut dyn StreamingTranscriber, // Результат с учётом всего принятого звука.
        session_id: Uuid,                              // Запись, которой принадлежат снимки.
        revision: u64,                                 // Номер последнего опубликованного снимка.
        last_text: String,                             // Предыдущий текст для пропуска повторов.
    },
}

/// Результат прохода для композера и диагностического журнала.
struct DecodedAudio {
    snapshot: Option<TranscriptSnapshot>, // None, если потоковый текст пока не изменился.
    segments: usize,                      // Число сегментов окна Whisper, ноль для GigaAM.
}

impl<'a> CaptureDecoder<'a> {
    /// Готовит распознаватель перекрывающихся окон.
    fn windowed(session_id: Uuid, transcriber: &'a mut dyn Transcriber) -> Self {
        Self::Windowed {
            transcriber,
            assembler: TranscriptAssembler::new(session_id),
        }
    }

    /// Возвращает период проверки команд и паузу между вызовами модели.
    fn intervals(&self) -> (Duration, Duration) {
        match self {
            Self::Windowed { .. } => (WORKER_POLL_INTERVAL, INFERENCE_INTERVAL),
            #[cfg(feature = "gigaam-dictation")]
            Self::Streaming { .. } => (STREAMING_POLL_INTERVAL, Duration::ZERO),
        }
    }

    /// Копирует нужный фрагмент и освобождает буфер до распознавания. Ошибка содержит
    /// индекс первого сохранившегося образца, если часть звука уже потеряна.
    fn audio_for_pass(
        &self,
        buffer: &Mutex<CaptureBuffer>,
        pass: DecodePass,
        processed_until: u64,
    ) -> Result<Option<AudioWindow>, u64> {
        let buffer = buffer.lock().unwrap_or_else(|error| error.into_inner());
        let Some(ring) = &buffer.ring else {
            return Ok((pass == DecodePass::Final).then(|| AudioWindow {
                start_sample: 0,
                samples: Vec::new(),
            }));
        };
        match self {
            Self::Windowed { .. } => {
                let seconds = if pass == DecodePass::Continue {
                    ROLLING_WINDOW_SECONDS
                } else {
                    BUFFER_SECONDS
                };
                let window = ring.snapshot(seconds * SAMPLE_RATE as usize);
                let minimum = SAMPLE_RATE as usize * FIRST_SNAPSHOT_MILLISECONDS / 1_000;
                if pass != DecodePass::Final && window.samples.len() < minimum {
                    return Ok(None);
                }
                if window.start_sample > processed_until {
                    return Err(window.start_sample);
                }
                Ok(Some(window))
            }
            #[cfg(feature = "gigaam-dictation")]
            Self::Streaming { .. } => {
                let window = ring.snapshot_since(processed_until)?;
                Ok((pass == DecodePass::Final || !window.samples.is_empty()).then_some(window))
            }
        }
    }

    /// Распознаёт звук и собирает новый снимок до его отправки рабочим потоком.
    fn decode(
        &mut self,
        window: &AudioWindow,
        is_final: bool,
        cancelled: &AtomicBool,
    ) -> Result<DecodedAudio, RecognitionError> {
        // Отмена могла прийти сразу после чтения буфера.
        if cancelled.load(Ordering::Acquire) {
            return Ok(DecodedAudio {
                snapshot: None,
                segments: 0,
            });
        }
        let decoded = match self {
            Self::Windowed {
                transcriber,
                assembler,
            } => {
                let segments = if window.samples.is_empty() {
                    Vec::new()
                } else {
                    transcriber.transcribe(&window.samples)?
                };
                DecodedAudio {
                    snapshot: Some(assembler.update(window, &segments, is_final)),
                    segments: segments.len(),
                }
            }
            #[cfg(feature = "gigaam-dictation")]
            Self::Streaming {
                transcriber,
                session_id,
                revision,
                last_text,
            } => {
                let text = if is_final {
                    if !window.samples.is_empty() {
                        transcriber.push(&window.samples)?;
                    }
                    // Stop сохраняет звук из очереди, а Cancel отбрасывает его результат.
                    if cancelled.load(Ordering::Acquire) {
                        return Ok(DecodedAudio {
                            snapshot: None,
                            segments: 0,
                        });
                    }
                    transcriber.finish()?
                } else {
                    transcriber.push(&window.samples)?
                };
                let snapshot = if is_final || text != last_text.as_str() {
                    *revision = revision.saturating_add(1);
                    last_text.clear();
                    last_text.push_str(text);
                    Some(TranscriptSnapshot {
                        session_id: *session_id,
                        revision: *revision,
                        text: text.to_owned(),
                        is_final,
                    })
                } else {
                    None
                };
                DecodedAudio {
                    snapshot,
                    segments: 0,
                }
            }
        };
        Ok(decoded)
    }
}

/// Загружает распознаватель отдельно, чтобы задержку прогрева проверять без модели.
trait ModelLoader {
    /// Возвращает локальный распознаватель или понятную ошибку загрузки модели.
    fn load(
        &self,
        store: &LocalModelStore,
        session_id: Uuid,
        session_started: Instant,
    ) -> Result<SessionTranscriber, RecognitionError>;
}

/// Использует проверенный контекст, который переиспользуется между записями.
struct CachedModelLoader;

impl ModelLoader for CachedModelLoader {
    /// Получает сохранённый контекст и создаёт лёгкую сессию распознавания.
    fn load(
        &self,
        store: &LocalModelStore,
        session_id: Uuid,
        session_started: Instant,
    ) -> Result<SessionTranscriber, RecognitionError> {
        let (context, lease) = load_model_context(store, session_id, session_started)?;
        match context {
            LoadedModel::Whisper(context) => {
                let cpu = whisper_rs::SystemInfo::default();
                log::info!(
                    "dictation session={session_id} state=whisper_cpu avx={} avx2={} fma={} f16c={}",
                    cpu.avx,
                    cpu.avx2,
                    cpu.fma,
                    cpu.f16c,
                );
                Ok(SessionTranscriber::Windowed(Box::new(WhisperTranscriber {
                    context,
                    _lease: lease,
                })))
            }
            #[cfg(feature = "gigaam-dictation")]
            LoadedModel::GigaAm(context) => {
                let stream = context.start().map_err(|_| RecognitionError::ModelLoad)?;
                Ok(SessionTranscriber::Streaming(Box::new(GigaAmTranscriber {
                    stream,
                    _lease: lease,
                })))
            }
        }
    }
}

/// Открывает источник аудио; в тесте его заменяет источник с заранее заданными блоками.
trait CaptureFactory {
    /// Запускает поток и передаёт каждый блок callback-обработчику.
    fn start(
        &self,
        session_id: Uuid,
        session_started: Instant,
        on_audio: AudioCallback,
        capture_enabled: Arc<AtomicBool>,
    ) -> Result<Box<dyn CaptureHandle>, MicrophoneError>;
}

/// Даёт рабочему потоку проверить ошибку и закрыть системный источник.
trait CaptureHandle: Send {
    /// Возвращает ошибку системного callback, если она уже пришла.
    fn try_error(&self) -> Option<MicrophoneError>;

    /// Останавливает захват и дожидается доставки уже накопленных блоков.
    fn stop(&mut self);
}

/// Передаёт обработчику все блоки очереди до её закрытия, включая принятые перед cutoff.
fn drain_audio_queue(audio: Receiver<AudioBlock>, sample_rate: u32, mut on_audio: AudioCallback) {
    while let Ok(block) = audio.recv() {
        on_audio(sample_rate, block);
    }
}

/// Использует системный микрофон из адаптера платформы.
struct SystemCaptureFactory;

impl CaptureFactory for SystemCaptureFactory {
    /// Запускает cpal и переносит его блоки в callback отдельным потоком.
    fn start(
        &self,
        session_id: Uuid,
        session_started: Instant,
        on_audio: AudioCallback,
        capture_enabled: Arc<AtomicBool>,
    ) -> Result<Box<dyn CaptureHandle>, MicrophoneError> {
        let mut microphone =
            MicrophoneSession::start(session_id, session_started, capture_enabled.clone())?;
        let sample_rate = microphone.sample_rate;
        let audio = microphone.take_audio();
        let errors = microphone.take_errors();
        let collector = thread::Builder::new()
            .name("workspace-dictation-audio".to_owned())
            .spawn(move || drain_audio_queue(audio, sample_rate, on_audio))
            .map_err(|_| MicrophoneError::StreamFailed)?;
        Ok(Box::new(SystemCapture {
            microphone: Some(microphone),
            errors,
            collector: Some(collector),
        }))
    }
}

/// Держит системный поток, очередь ошибок и поток переноса аудиоблоков.
struct SystemCapture {
    microphone: Option<MicrophoneSession>, // Сохраняет микрофон активным до явной остановки.
    errors: Receiver<MicrophoneError>,     // Ошибки callback системы.
    collector: Option<JoinHandle<()>>,     // Рабочий поток доставки блоков в кольцо.
}

impl CaptureHandle for SystemCapture {
    /// Возвращает первую доступную ошибку системного аудиопотока.
    fn try_error(&self) -> Option<MicrophoneError> {
        self.errors.try_recv().ok()
    }

    /// Закрывает системный поток, затем обрабатывает уже поставленные в очередь блоки.
    fn stop(&mut self) {
        if let Some(mut microphone) = self.microphone.take() {
            microphone.stop();
        }
        if let Some(collector) = self.collector.take() {
            let _ = collector.join();
        }
    }
}

impl Drop for SystemCapture {
    /// Закрывает микрофон и при раннем выходе из цикла распознавания.
    fn drop(&mut self) {
        self.stop();
    }
}

/// Загруженная локальная модель Whisper с независимым состоянием для повторных проходов.
struct WhisperTranscriber {
    context: Arc<WhisperContext>, // Разделяет уже загруженные веса между последовательными записями.
    _lease: ModelContextLease,    // Не даёт таймеру выгрузить активный контекст.
}

/// На Windows подбирает контекст под длину окна, оставляя модели запас после последнего звука.
#[cfg(target_os = "windows")]
fn windows_audio_context(samples: usize, model_limit: i32) -> i32 {
    // Одна позиция энкодера покрывает 20 мс. Дополняем окно минимум 1,28 с тишины.
    const SAMPLES_PER_POSITION: usize = SAMPLE_RATE as usize / 50;
    const PADDING_POSITIONS: usize = 64;
    let positions = samples.div_ceil(SAMPLES_PER_POSITION) + PADDING_POSITIONS;
    positions
        .next_multiple_of(PADDING_POSITIONS)
        .min(model_limit as usize) as i32
}

impl Transcriber for WhisperTranscriber {
    /// Запускает русский режим Whisper и извлекает текст с временными метками.
    fn transcribe(&mut self, samples: &[f32]) -> Result<Vec<TimedSegment>, RecognitionError> {
        let mut state = self
            .context
            .create_state()
            .map_err(|_| RecognitionError::ModelLoad)?;
        let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
        params.set_language(Some("ru"));
        params.set_n_threads(4);
        params.set_no_context(true);
        params.set_suppress_blank(true);
        params.set_print_progress(false);
        #[cfg(target_os = "windows")]
        params.set_audio_ctx(windows_audio_context(
            samples.len(),
            self.context.n_audio_ctx(),
        ));
        state
            .full(params, samples)
            .map_err(|_| RecognitionError::Transcription)?;

        let count = state.full_n_segments();
        let mut segments = Vec::with_capacity(count as usize);
        for index in 0..count {
            let segment = state
                .get_segment(index)
                .ok_or(RecognitionError::Transcription)?;
            let text = segment
                .to_str()
                .map_err(|_| RecognitionError::Transcription)?
                .to_owned();
            let start = segment.start_timestamp().max(0) as u64 * SAMPLE_RATE as u64 / 100;
            let end = segment.end_timestamp().max(0) as u64 * SAMPLE_RATE as u64 / 100;
            segments.push(TimedSegment { start, end, text });
        }
        Ok(segments)
    }
}

/// Сохраняет подтверждённый текст и заменяемый хвост последнего окна.
struct TranscriptAssembler {
    session_id: Uuid,     // Сессия для всех создаваемых ею снимков.
    revision: u64,        // Следующий номер полного снимка.
    committed_until: u64, // Абсолютная позиция аудио, уже перенесённая в постоянный текст.
    committed: String,    // Слова, уже вышедшие из скользящего окна.
}

impl TranscriptAssembler {
    /// Начинает пустую запись с нулевой позиции звука.
    fn new(session_id: Uuid) -> Self {
        Self {
            session_id,
            revision: 0,
            committed_until: 0,
            committed: String::new(),
        }
    }

    /// Обновляет старую часть и строит полный текст с потенциально меняющимся хвостом.
    fn update(
        &mut self,
        window: &AudioWindow,
        segments: &[TimedSegment],
        final_pass: bool,
    ) -> TranscriptSnapshot {
        let window_end = window
            .start_sample
            .saturating_add(window.samples.len() as u64);
        let stable_cutoff = if final_pass {
            window_end
        } else {
            window_end.saturating_sub(STABLE_DELAY_SECONDS as u64 * SAMPLE_RATE as u64)
        };
        let mut pending = String::new();
        for segment in segments {
            let absolute_start = window.start_sample.saturating_add(segment.start);
            let absolute_end = window
                .start_sample
                .saturating_add(segment.end.max(segment.start));
            if absolute_end <= self.committed_until {
                continue;
            }
            // Новое окно может объединить сохранённую фразу с её ещё не видимой частью.
            let text = if absolute_start < self.committed_until {
                trim_committed_overlap(&self.committed, &segment.text)
            } else {
                segment.text.trim().to_owned()
            };
            if text.is_empty() {
                self.committed_until = self.committed_until.max(absolute_end.min(stable_cutoff));
                continue;
            }
            if absolute_end <= stable_cutoff {
                append_segment(&mut self.committed, &text);
                self.committed_until = self.committed_until.max(absolute_end);
            } else {
                append_segment(&mut pending, &text);
            }
        }
        self.revision = self.revision.saturating_add(1);
        let mut text = self.committed.clone();
        append_segment(&mut text, &pending);
        TranscriptSnapshot {
            session_id: self.session_id,
            revision: self.revision,
            text,
            is_final: final_pass,
        }
    }
}

/// Склеивает фразу модели с пробелом, не теряя пунктуацию внутри неё.
fn append_segment(target: &mut String, segment: &str) {
    let segment = segment.trim();
    if segment.is_empty() {
        return;
    }
    if !target.is_empty() {
        target.push(' ');
    }
    target.push_str(segment);
}

/// Убирает уже сохранённые слова в начале сегмента, пересекающего границу аудиоокон.
fn trim_committed_overlap(committed: &str, segment: &str) -> String {
    let committed_words: Vec<_> = committed
        .split_whitespace()
        .map(|word| (word, normalized_word(word)))
        .filter(|(_, normalized)| !normalized.is_empty())
        .collect();
    let segment_words: Vec<_> = segment
        .split_whitespace()
        .map(|word| (word, normalized_word(word)))
        .filter(|(_, normalized)| !normalized.is_empty())
        .collect();
    let maximum = committed_words.len().min(segment_words.len());
    let overlap = (1..=maximum)
        .rev()
        .find(|length| {
            committed_words[committed_words.len() - length..]
                .iter()
                .map(|(_, word)| word)
                .eq(segment_words[..*length].iter().map(|(_, word)| word))
        })
        .unwrap_or(0);
    segment_words[overlap..]
        .iter()
        .map(|(word, _)| *word)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Сравнивает слова без регистра и внешней пунктуации.
fn normalized_word(word: &str) -> String {
    word.chars()
        .filter(|character| character.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt;

    /// Короткие окна получают запас после речи, полные используют весь контекст модели.
    #[cfg(target_os = "windows")]
    #[test]
    fn windows_context_covers_short_windows_and_respects_model_limit() {
        let rate = SAMPLE_RATE as usize;
        assert_eq!(windows_audio_context(rate * 12 / 10, 1500), 128);
        assert_eq!(windows_audio_context(rate * 12 / 10 + 1281, 1500), 192);
        assert_eq!(windows_audio_context(rate * 10, 1500), 576);
        assert_eq!(windows_audio_context(rate * 30, 1500), 1500);
        assert_eq!(windows_audio_context(rate * 60, 1500), 1500);
    }

    /// Проверяет настоящее распознавание короткого и полного фрагмента русской речи.
    #[test]
    #[ignore = "нужны WORKSPACE_DICTATION_TEST_PROFILE и WORKSPACE_DICTATION_TEST_PCM"]
    fn whisper_transcribes_russian_pcm() {
        let profile = std::env::var_os("WORKSPACE_DICTATION_TEST_PROFILE")
            .expect("укажите каталог профиля с проверенной моделью Whisper");
        let pcm_path = std::env::var_os("WORKSPACE_DICTATION_TEST_PCM")
            .expect("укажите тестовое моно PCM s16le с частотой 16 кГц");
        let pcm = std::fs::read(pcm_path).expect("не удалось прочитать тестовое PCM");
        let mut frames = pcm.chunks_exact(2);
        let samples: Vec<_> = frames
            .by_ref()
            .map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.)
            .collect();
        let first_window_len = SAMPLE_RATE as usize * FIRST_SNAPSHOT_MILLISECONDS / 1000;
        assert!(
            frames.remainder().is_empty() && samples.len() > first_window_len,
            "тестовое PCM должно содержать больше 1,2 секунды целых 16-битных образцов"
        );

        let store = LocalModelStore::new(profile);
        let session_id = Uuid::new_v4();
        let mut transcriber = match CachedModelLoader
            .load(&store, session_id, Instant::now())
            .expect("Whisper должен загрузить модель из профиля")
        {
            SessionTranscriber::Windowed(transcriber) => transcriber,
            #[cfg(feature = "gigaam-dictation")]
            SessionTranscriber::Streaming(_) => {
                panic!("тестовый профиль должен использовать Whisper")
            }
        };
        eprintln!("Whisper CPU: {:?}", whisper_rs::SystemInfo::default());
        let mut assembler = TranscriptAssembler::new(session_id);
        for (samples, final_pass, expected) in [
            (&samples[..first_window_len], false, "привет"),
            (&samples[..], true, "русского текста"),
        ] {
            let window = AudioWindow {
                start_sample: 0,
                samples: samples.to_vec(),
            };
            let started = Instant::now();
            let segments = transcriber
                .transcribe(&window.samples)
                .expect("Whisper должен обработать тестовую речь");
            let snapshot = assembler.update(&window, &segments, final_pass);
            eprintln!(
                "final={final_pass} audio_ms={} inference_ms={} segments={}",
                samples.len() * 1000 / SAMPLE_RATE as usize,
                started.elapsed().as_millis(),
                segments.len(),
            );
            assert!(
                snapshot.text.to_lowercase().contains(expected),
                "в снимке должно быть «{expected}»"
            );
        }
    }

    /// Пропускает настоящую GigaAM через рабочий цикл с воспроизводимым аудиозахватом.
    #[cfg(feature = "gigaam-dictation")]
    #[test]
    #[ignore = "нужны WORKSPACE_GIGAAM_TEST_PROFILE, WORKSPACE_DICTATION_TEST_PCM и ONNX Runtime"]
    fn gigaam_worker_transcribes_russian_pcm() {
        let profile = std::env::var_os("WORKSPACE_GIGAAM_TEST_PROFILE")
            .expect("укажите каталог профиля с проверенной моделью GigaAM");
        let pcm_path = std::env::var_os("WORKSPACE_DICTATION_TEST_PCM")
            .expect("укажите тестовое моно PCM s16le с частотой 16 кГц");
        let pcm = std::fs::read(pcm_path).expect("не удалось прочитать тестовое PCM");
        assert!(!pcm.is_empty() && pcm.len().is_multiple_of(2));
        let capture = FakeCaptureFactory {
            blocks: pcm
                .chunks(SAMPLE_RATE as usize / 5)
                .map(|block| AudioBlock {
                    samples: block
                        .chunks_exact(2)
                        .map(|pair| f32::from(i16::from_le_bytes([pair[0], pair[1]])) / 32768.)
                        .collect(),
                    rms_level: 0.1,
                })
                .collect(),
        };

        let session_id = Uuid::new_v4();
        let (commands, commands_rx) = mpsc::channel();
        let (events_tx, mut events_rx) = futures::channel::mpsc::unbounded();
        let cancelled = Arc::new(AtomicBool::new(false));
        let worker_cancelled = cancelled.clone();
        let worker = thread::spawn(move || {
            run_session(
                LocalModelStore::for_kind(profile, ModelKind::GigaAm),
                session_id,
                commands_rx,
                events_tx,
                worker_cancelled,
                Arc::new(AtomicBool::new(true)),
                Arc::new(Mutex::new(CaptureBuffer::new())),
                Instant::now(),
                &capture,
                &CachedModelLoader,
            );
        });
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .expect("среда ожидания событий должна запуститься");
        let result = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(30), async {
                let mut partial = None;
                let mut finished = None;
                while let Some(event) = events_rx.next().await {
                    match event {
                        RecognitionEvent::Snapshot(snapshot) if snapshot.is_final => {
                            finished = Some(snapshot);
                        }
                        RecognitionEvent::Snapshot(snapshot) if partial.is_none() => {
                            partial = Some(snapshot);
                            commands
                                .send(SessionCommand::Stop(Instant::now()))
                                .expect("рабочий поток должен принять команду остановки");
                        }
                        RecognitionEvent::Failed(error) => panic!("сессия GigaAM: {error:?}"),
                        RecognitionEvent::Stopped => break,
                        _ => {}
                    }
                }
                (partial, finished)
            })
            .await
        });
        if result.is_err() {
            cancelled.store(true, Ordering::Release);
            let _ = commands.send(SessionCommand::Cancel);
        }
        worker.join().expect("рабочий поток должен завершиться");
        let (partial, finished) = result.expect("сессия должна завершиться за 30 секунд");
        let partial = partial.expect("до остановки должен быть промежуточный текст");
        let finished = finished.expect("до события остановки должен быть итоговый текст");
        assert_eq!(partial.session_id, session_id);
        assert!(partial.text.to_lowercase().contains("привет"));
        assert!(finished.revision > partial.revision);
        assert!(finished.text.to_lowercase().contains("русского текста"));
    }

    /// Повторяет промежуточный текст и отдаёт новый текст только при завершении.
    #[cfg(feature = "gigaam-dictation")]
    #[derive(Default)]
    struct RecordingStream {
        received: Vec<f32>, // Все принятые образцы для проверки порядка и отсутствия повторов.
        finished: usize,    // Число вызовов завершения потока.
    }

    #[cfg(feature = "gigaam-dictation")]
    impl StreamingTranscriber for RecordingStream {
        /// Сохраняет входной блок и имитирует стабильный промежуточный текст.
        fn push(&mut self, samples: &[f32]) -> Result<&str, RecognitionError> {
            self.received.extend_from_slice(samples);
            Ok("Проверка")
        }

        /// Отдаёт последний фрагмент, даже если новых образцов к остановке уже нет.
        fn finish(&mut self) -> Result<&str, RecognitionError> {
            self.finished += 1;
            Ok("Проверка завершена")
        }
    }

    /// Поток читает новые образцы один раз, пропускает повторы текста и завершает пустой хвост.
    #[cfg(feature = "gigaam-dictation")]
    #[test]
    fn streaming_reads_only_new_audio_and_flushes_without_new_samples() {
        let session_id = Uuid::new_v4();
        let mut model = RecordingStream::default();
        let mut decoder = CaptureDecoder::Streaming {
            transcriber: &mut model,
            session_id,
            revision: 0,
            last_text: String::new(),
        };
        let buffer = Mutex::new(CaptureBuffer {
            accepting: true,
            ring: Some(AudioRing::new(SAMPLE_RATE)),
        });
        let cancelled = AtomicBool::new(false);
        for (samples, pass, cursor, revision) in [
            ([1., 2.], DecodePass::First, 0, Some(1)),
            ([3., 4.], DecodePass::Continue, 2, None),
        ] {
            buffer
                .lock()
                .unwrap()
                .ring
                .as_mut()
                .unwrap()
                .push_mono(&samples);
            let window = decoder
                .audio_for_pass(&buffer, pass, cursor)
                .unwrap()
                .unwrap();
            let update = decoder.decode(&window, false, &cancelled).unwrap();
            assert_eq!(update.snapshot.map(|snapshot| snapshot.revision), revision);
        }
        assert!(
            decoder
                .audio_for_pass(&buffer, DecodePass::Continue, 4)
                .unwrap()
                .is_none()
        );
        let final_window = decoder
            .audio_for_pass(&buffer, DecodePass::Final, 4)
            .unwrap()
            .unwrap();
        assert!(final_window.samples.is_empty());
        let update = decoder.decode(&final_window, true, &cancelled).unwrap();
        assert_eq!(
            update.snapshot,
            Some(TranscriptSnapshot {
                session_id,
                revision: 2,
                text: "Проверка завершена".to_owned(),
                is_final: true,
            })
        );
        assert_eq!(model.received, [1., 2., 3., 4.]);
        assert_eq!(model.finished, 1);
    }

    /// Источник для теста передаёт блоки сразу, не включая настоящий микрофон.
    struct FakeCaptureFactory {
        blocks: Vec<AudioBlock>, // Заданные тестом блоки аудио.
    }

    impl CaptureFactory for FakeCaptureFactory {
        /// Передаёт подготовленные блоки обработчику и возвращает пустой fake-сеанс.
        fn start(
            &self,
            _session_id: Uuid,
            _session_started: Instant,
            mut on_audio: Box<dyn FnMut(u32, AudioBlock) + Send>,
            _capture_enabled: Arc<AtomicBool>,
        ) -> Result<Box<dyn CaptureHandle>, MicrophoneError> {
            for block in self.blocks.iter().map(|block| AudioBlock {
                samples: block.samples.clone(),
                rms_level: block.rms_level,
            }) {
                on_audio(SAMPLE_RATE, block);
            }
            Ok(Box::new(FakeCaptureHandle))
        }
    }

    /// Пустая ошибка fake-источника, который уже выдал заданное аудио.
    struct FakeCaptureHandle;

    impl CaptureHandle for FakeCaptureHandle {
        /// Тестовый источник не создаёт системных ошибок.
        fn try_error(&self) -> Option<MicrophoneError> {
            None
        }

        /// Тестовый источник не держит внешних ресурсов.
        fn stop(&mut self) {}
    }

    /// Удерживает callback, чтобы тест мог подать блок уже после cutoff.
    struct HeldCallbackFactory {
        callback: SharedAudioCallback, // Сохраняет callback до проверки позднего блока.
    }

    impl CaptureFactory for HeldCallbackFactory {
        /// Записывает начальный блок и сохраняет callback для проверок cutoff.
        fn start(
            &self,
            _session_id: Uuid,
            _session_started: Instant,
            mut on_audio: AudioCallback,
            _capture_enabled: Arc<AtomicBool>,
        ) -> Result<Box<dyn CaptureHandle>, MicrophoneError> {
            on_audio(
                SAMPLE_RATE,
                AudioBlock {
                    samples: vec![0.1; SAMPLE_RATE as usize * 3],
                    rms_level: 0.1,
                },
            );
            *self
                .callback
                .lock()
                .unwrap_or_else(|error| error.into_inner()) = Some(on_audio);
            Ok(Box::new(FakeCaptureHandle))
        }
    }

    /// Приостанавливает первый decode и сообщает число переданных ему samples.
    struct BlockingTranscriber {
        entered: Option<mpsc::Sender<usize>>,
        release: Receiver<()>,
        calls: usize,
    }

    impl Transcriber for BlockingTranscriber {
        /// Ждёт разрешения теста на первом проходе, затем возвращает фиксированный сегмент.
        fn transcribe(&mut self, samples: &[f32]) -> Result<Vec<TimedSegment>, RecognitionError> {
            self.calls += 1;
            if let Some(entered) = self.entered.take() {
                let _ = entered.send(samples.len());
                self.release
                    .recv_timeout(Duration::from_secs(3))
                    .expect("тест должен отпустить decode");
            }
            Ok(vec![TimedSegment {
                start: 0,
                end: samples.len() as u64,
                text: "Записанный текст".to_owned(),
            }])
        }
    }

    /// Возвращает фиксированный сегмент, не загружая файл модели.
    struct FakeTranscriber;

    impl Transcriber for FakeTranscriber {
        /// Имитирует стабильный результат модели для каждого прохода.
        fn transcribe(&mut self, _samples: &[f32]) -> Result<Vec<TimedSegment>, RecognitionError> {
            Ok(vec![TimedSegment {
                start: 0,
                end: SAMPLE_RATE as u64,
                text: "Проверка работает".to_owned(),
            }])
        }
    }

    /// Запоминает размер последнего аудио, чтобы проверить финальный cutoff.
    struct CountingTranscriber(Arc<std::sync::atomic::AtomicUsize>);

    impl Transcriber for CountingTranscriber {
        /// Запоминает объём каждого прохода и возвращает короткий тестовый текст.
        fn transcribe(&mut self, samples: &[f32]) -> Result<Vec<TimedSegment>, RecognitionError> {
            self.0.store(samples.len(), Ordering::Release);
            Ok(vec![TimedSegment {
                start: 0,
                end: samples.len() as u64,
                text: "Хвост сохранён".to_owned(),
            }])
        }
    }

    /// Блокирует финальный проход, чтобы отмену можно было послать точно во время decode.
    struct BlockingFinalTranscriber {
        final_entered: Sender<()>,
        final_release: Receiver<()>,
        calls: usize,
    }

    impl Transcriber for BlockingFinalTranscriber {
        /// Задерживает второй проход и после него возвращает фиксированный сегмент.
        fn transcribe(&mut self, samples: &[f32]) -> Result<Vec<TimedSegment>, RecognitionError> {
            self.calls += 1;
            if self.calls == 2 {
                let _ = self.final_entered.send(());
                self.final_release
                    .recv_timeout(Duration::from_secs(3))
                    .expect("тест должен отпустить финальный decode");
            }
            Ok(vec![TimedSegment {
                start: 0,
                end: samples.len() as u64,
                text: "Финальный текст".to_owned(),
            }])
        }
    }

    /// Задерживает подготовку модели, пока тест проверяет, что микрофон уже пишет.
    struct DelayedModelLoader {
        entered: Sender<()>,   // Сообщает, что модельный прогрев начался.
        release: Receiver<()>, // Разрешает тесту завершить имитацию прогрева.
        samples_seen: Arc<std::sync::atomic::AtomicUsize>, // Число образцов, переданных тестовому распознавателю.
    }

    impl ModelLoader for DelayedModelLoader {
        /// Ждёт тестовый сигнал и возвращает распознаватель без загрузки модели.
        fn load(
            &self,
            _store: &LocalModelStore,
            _session_id: Uuid,
            _session_started: Instant,
        ) -> Result<SessionTranscriber, RecognitionError> {
            let _ = self.entered.send(());
            let _ = self.release.recv();
            Ok(SessionTranscriber::Windowed(Box::new(
                RecordingTranscriber {
                    samples_seen: self.samples_seen.clone(),
                },
            )))
        }
    }

    /// Запоминает длительность окна, не сохраняя его звук или распознанный текст.
    struct RecordingTranscriber {
        samples_seen: Arc<std::sync::atomic::AtomicUsize>, // Число образцов последнего вызова.
    }

    impl Transcriber for RecordingTranscriber {
        /// Возвращает пустой текст и записывает только число переданных образцов.
        fn transcribe(&mut self, samples: &[f32]) -> Result<Vec<TimedSegment>, RecognitionError> {
            self.samples_seen.store(samples.len(), Ordering::Release);
            Ok(Vec::new())
        }
    }

    /// Подтверждённые слова сохраняются, а незакрытый хвост можно исправить.
    #[test]
    fn assembler_keeps_full_transcript_and_revises_rolling_tail() {
        let session = Uuid::new_v4();
        let mut assembler = TranscriptAssembler::new(session);
        let samples = vec![0.; 8 * SAMPLE_RATE as usize];
        let window = AudioWindow {
            start_sample: 0,
            samples,
        };

        let first = assembler.update(
            &window,
            &[
                TimedSegment {
                    start: 0,
                    end: SAMPLE_RATE as u64,
                    text: "Привет".to_owned(),
                },
                TimedSegment {
                    start: 2 * SAMPLE_RATE as u64,
                    end: 3 * SAMPLE_RATE as u64,
                    text: "мир".to_owned(),
                },
                TimedSegment {
                    start: 6 * SAMPLE_RATE as u64,
                    end: 7 * SAMPLE_RATE as u64,
                    text: "сегодня".to_owned(),
                },
            ],
            false,
        );
        assert_eq!(first.text, "Привет мир сегодня");

        let second = assembler.update(
            &window,
            &[
                TimedSegment {
                    start: 0,
                    end: SAMPLE_RATE as u64,
                    text: "Привет".to_owned(),
                },
                TimedSegment {
                    start: 2 * SAMPLE_RATE as u64,
                    end: 3 * SAMPLE_RATE as u64,
                    text: "мир".to_owned(),
                },
                TimedSegment {
                    start: 6 * SAMPLE_RATE as u64,
                    end: 7 * SAMPLE_RATE as u64,
                    text: "вчера".to_owned(),
                },
            ],
            false,
        );
        assert_eq!(second.text, "Привет мир вчера");
        assert!(second.revision > first.revision);
    }

    /// Финальный проход отмечает снимок как окончательный и переносит весь хвост.
    #[test]
    fn final_snapshot_commits_last_segment() {
        let mut assembler = TranscriptAssembler::new(Uuid::new_v4());
        let window = AudioWindow {
            start_sample: 0,
            samples: vec![0.; SAMPLE_RATE as usize * 3],
        };
        let snapshot = assembler.update(
            &window,
            &[TimedSegment {
                start: 0,
                end: SAMPLE_RATE as u64,
                text: "Готово.".to_owned(),
            }],
            true,
        );
        assert!(snapshot.is_final);
        assert_eq!(snapshot.text, "Готово.");
    }

    /// Сегмент, пересекающий границу сохранённого текста, сохраняет новые слова.
    #[test]
    fn assembler_keeps_suffix_when_segment_crosses_commit_boundary() {
        let mut assembler = TranscriptAssembler::new(Uuid::new_v4());
        let window = AudioWindow {
            start_sample: 0,
            samples: vec![0.; SAMPLE_RATE as usize * 10],
        };
        let first = assembler.update(
            &window,
            &[
                TimedSegment {
                    start: 0,
                    end: SAMPLE_RATE as u64 * 5,
                    text: "Привет мир".to_owned(),
                },
                TimedSegment {
                    start: SAMPLE_RATE as u64 * 5,
                    end: SAMPLE_RATE as u64 * 6,
                    text: "старые".to_owned(),
                },
            ],
            false,
        );
        assert_eq!(first.text, "Привет мир старые");

        let revised = assembler.update(
            &window,
            &[TimedSegment {
                start: SAMPLE_RATE as u64 * 5,
                end: SAMPLE_RATE as u64 * 7,
                text: "старые новые".to_owned(),
            }],
            false,
        );
        assert_eq!(revised.text, "Привет мир старые новые");
    }

    /// Рабочий цикл финализирует текст и закрывается с fake-захватом и fake-моделью.
    #[test]
    fn worker_loop_uses_injected_capture_and_transcriber() {
        let session_id = Uuid::new_v4();
        let (commands, command_rx) = mpsc::channel();
        commands.send(SessionCommand::Stop(Instant::now())).unwrap();
        let (events_tx, mut events_rx) = futures::channel::mpsc::unbounded();
        let cancelled = Arc::new(AtomicBool::new(false));
        let capture_enabled = Arc::new(AtomicBool::new(true));
        let buffer = Arc::new(Mutex::new(CaptureBuffer::new()));
        let capture = FakeCaptureFactory {
            blocks: vec![AudioBlock {
                samples: vec![0.1; SAMPLE_RATE as usize * 3],
                rms_level: 0.1,
            }],
        };
        let mut transcriber = FakeTranscriber;

        run_recognition_loop(
            session_id,
            command_rx,
            events_tx,
            cancelled,
            &capture,
            &mut transcriber,
            Instant::now(),
            capture_enabled,
            buffer,
        );

        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Listening)
        ));
        let Some(RecognitionEvent::Snapshot(snapshot)) =
            futures::executor::block_on(events_rx.next())
        else {
            panic!("ожидался финальный снимок fake-распознавания");
        };
        assert_eq!(snapshot.session_id, session_id);
        assert_eq!(snapshot.text, "Проверка работает");
        assert!(snapshot.is_final);
        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Stopped)
        ));
    }

    /// Collector вычитывает уже поставленные блоки после cutoff и до финального чтения буфера.
    #[test]
    fn queued_audio_is_drained_after_capture_cutoff() {
        let buffer = Arc::new(Mutex::new(CaptureBuffer::new()));
        let (audio_tx, audio_rx) = mpsc::channel();
        for _ in 0..2 {
            audio_tx
                .send(AudioBlock {
                    samples: vec![0.1; SAMPLE_RATE as usize],
                    rms_level: 0.1,
                })
                .unwrap();
        }
        drop(audio_tx);
        let capture_enabled = Arc::new(AtomicBool::new(false));
        let callback_buffer = buffer.clone();
        drain_audio_queue(
            audio_rx,
            SAMPLE_RATE,
            Box::new(move |sample_rate, block| {
                let mut buffer = callback_buffer
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                if buffer.accepting {
                    buffer
                        .ring
                        .get_or_insert_with(|| AudioRing::new(sample_rate))
                        .push_mono(&block.samples);
                }
            }),
        );

        assert_eq!(
            buffer
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .ring
                .as_ref()
                .map(AudioRing::len),
            Some(SAMPLE_RATE as usize * 2)
        );
        assert!(!capture_enabled.load(Ordering::Acquire));
    }

    /// Stop ждёт хвост callback, включает его в итоговое аудио и завершает финальным снимком.
    #[test]
    fn stop_keeps_audio_arriving_during_grace_period() {
        let session_id = Uuid::new_v4();
        let (commands, command_rx) = mpsc::channel();
        let (events_tx, mut events_rx) = futures::channel::mpsc::unbounded();
        let cancelled = Arc::new(AtomicBool::new(false));
        let capture_enabled = Arc::new(AtomicBool::new(true));
        let buffer = Arc::new(Mutex::new(CaptureBuffer::new()));
        let callback = Arc::new(Mutex::new(None));
        let capture = HeldCallbackFactory {
            callback: callback.clone(),
        };
        let final_samples = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_capture_enabled = capture_enabled.clone();
        let worker = thread::spawn({
            let final_samples = final_samples.clone();
            move || {
                let mut transcriber = CountingTranscriber(final_samples);
                run_recognition_loop(
                    session_id,
                    command_rx,
                    events_tx,
                    cancelled,
                    &capture,
                    &mut transcriber,
                    Instant::now(),
                    worker_capture_enabled,
                    buffer,
                );
            }
        });

        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Listening)
        ));
        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Snapshot(snapshot)) if !snapshot.is_final
        ));
        let stop_at = Instant::now();
        commands.send(SessionCommand::Stop(stop_at)).unwrap();
        thread::sleep(Duration::from_millis(80));
        callback
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_mut()
            .expect("захват сохраняет callback")(
            SAMPLE_RATE,
            AudioBlock {
                samples: vec![0.2; SAMPLE_RATE as usize],
                rms_level: 0.2,
            },
        );
        worker.join().expect("рабочий поток должен завершиться");

        assert_eq!(
            final_samples.load(Ordering::Acquire),
            SAMPLE_RATE as usize * 4,
            "финальное распознавание включает блок, пришедший в grace period"
        );
        loop {
            match futures::executor::block_on(events_rx.next()) {
                Some(RecognitionEvent::Snapshot(snapshot)) if snapshot.is_final => break,
                Some(RecognitionEvent::Level(_)) => continue,
                event => panic!("ожидался финальный снимок, получено {event:?}"),
            }
        }
        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Stopped)
        ));
    }

    /// Cancel во время финального decode подавляет снимок, даже если модель вернула текст.
    #[test]
    fn cancel_during_final_decode_suppresses_final_snapshot() {
        let session_id = Uuid::new_v4();
        let (commands, command_rx) = mpsc::channel();
        let (events_tx, mut events_rx) = futures::channel::mpsc::unbounded();
        let cancelled = Arc::new(AtomicBool::new(false));
        let capture_enabled = Arc::new(AtomicBool::new(true));
        let buffer = Arc::new(Mutex::new(CaptureBuffer::new()));
        let capture = FakeCaptureFactory {
            blocks: vec![AudioBlock {
                samples: vec![0.1; SAMPLE_RATE as usize * 3],
                rms_level: 0.1,
            }],
        };
        let (final_entered, final_entered_rx) = mpsc::channel();
        let (final_release, final_release_rx) = mpsc::channel();
        let worker_cancelled = cancelled.clone();
        let worker_capture_enabled = capture_enabled.clone();
        let worker = thread::spawn(move || {
            let mut transcriber = BlockingFinalTranscriber {
                final_entered,
                final_release: final_release_rx,
                calls: 0,
            };
            run_recognition_loop(
                session_id,
                command_rx,
                events_tx,
                worker_cancelled,
                &capture,
                &mut transcriber,
                Instant::now(),
                worker_capture_enabled,
                buffer,
            );
        });

        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Listening)
        ));
        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Snapshot(snapshot)) if !snapshot.is_final
        ));
        commands.send(SessionCommand::Stop(Instant::now())).unwrap();
        final_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("должен начаться финальный decode");
        cancelled.store(true, Ordering::Release);
        commands.send(SessionCommand::Cancel).unwrap();
        final_release.send(()).unwrap();
        worker.join().expect("рабочий поток должен завершиться");

        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Stopped)
        ));
    }

    /// Первый снимок не ждёт двух секунд звука и не ждёт полного интервала повтора.
    #[test]
    fn first_snapshot_uses_short_audio_threshold() {
        let session_id = Uuid::new_v4();
        let (commands, command_rx) = mpsc::channel();
        let (events_tx, mut events_rx) = futures::channel::mpsc::unbounded();
        let cancelled = Arc::new(AtomicBool::new(false));
        let capture_enabled = Arc::new(AtomicBool::new(true));
        let buffer = Arc::new(Mutex::new(CaptureBuffer::new()));
        let capture = FakeCaptureFactory {
            blocks: vec![AudioBlock {
                samples: vec![0.1; SAMPLE_RATE as usize * 13 / 10],
                rms_level: 0.1,
            }],
        };
        let worker_capture_enabled = capture_enabled.clone();
        let worker = thread::spawn(move || {
            let mut transcriber = FakeTranscriber;
            run_recognition_loop(
                session_id,
                command_rx,
                events_tx,
                cancelled,
                &capture,
                &mut transcriber,
                Instant::now(),
                worker_capture_enabled,
                buffer,
            );
        });

        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Listening)
        ));
        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Snapshot(snapshot)) if !snapshot.is_final
        ));
        commands.send(SessionCommand::Stop(Instant::now())).unwrap();
        worker.join().expect("рабочий поток должен завершиться");
    }

    /// Микрофон уже пишет и сохраняет начало речи, пока fake-модель завершает прогрев.
    #[test]
    fn capture_starts_before_delayed_model_load_and_stop_keeps_only_cutoff_audio() {
        let session_id = Uuid::new_v4();
        let (commands, command_rx) = mpsc::channel();
        let (events_tx, mut events_rx) = futures::channel::mpsc::unbounded();
        let cancelled = Arc::new(AtomicBool::new(false));
        let capture_enabled = Arc::new(AtomicBool::new(true));
        let buffer = Arc::new(Mutex::new(CaptureBuffer::new()));
        let callback = Arc::new(Mutex::new(None));
        let capture = HeldCallbackFactory {
            callback: callback.clone(),
        };
        let (model_entered_tx, model_entered_rx) = mpsc::channel();
        let (model_release_tx, model_release_rx) = mpsc::channel();
        let samples_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_buffer = buffer.clone();
        let worker_capture_enabled = capture_enabled.clone();
        let worker = thread::spawn(move || {
            let loader = DelayedModelLoader {
                entered: model_entered_tx,
                release: model_release_rx,
                samples_seen: samples_seen.clone(),
            };
            run_session(
                LocalModelStore::new(std::env::temp_dir().join("dictation-delayed-model")),
                session_id,
                command_rx,
                events_tx,
                cancelled,
                worker_capture_enabled,
                worker_buffer,
                Instant::now(),
                &capture,
                &loader,
            );
            samples_seen
        });

        model_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("прогрев модели должен начаться после старта захвата");
        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Listening)
        ));
        let expected_samples = SAMPLE_RATE as usize * 3;
        assert_eq!(
            buffer
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .ring
                .as_ref()
                .map(AudioRing::len),
            Some(expected_samples)
        );

        close_capture(&buffer, &capture_enabled);
        commands.send(SessionCommand::Stop(Instant::now())).unwrap();
        if let Some(callback) = callback
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_mut()
        {
            callback(
                SAMPLE_RATE,
                AudioBlock {
                    samples: vec![0.2; SAMPLE_RATE as usize],
                    rms_level: 0.2,
                },
            );
        }
        assert_eq!(
            buffer
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .ring
                .as_ref()
                .map(AudioRing::len),
            Some(expected_samples)
        );
        model_release_tx.send(()).unwrap();
        let samples_seen = worker.join().expect("рабочий поток должен завершиться");
        assert_eq!(samples_seen.load(Ordering::Acquire), expected_samples);

        let mut snapshots = Vec::new();
        loop {
            match futures::executor::block_on(events_rx.next()) {
                Some(RecognitionEvent::Snapshot(snapshot)) => snapshots.push(snapshot),
                Some(RecognitionEvent::Stopped) => break,
                Some(_) => {}
                None => panic!("канал событий должен завершиться вместе с сессией"),
            }
        }
        assert_eq!(snapshots.len(), 1);
        assert!(snapshots[0].is_final);
    }

    /// Отмена во время прогрева закрывает микрофон и запрещает поздний снимок.
    #[test]
    fn cancel_during_delayed_model_load_discards_prebuffered_audio() {
        let session_id = Uuid::new_v4();
        let (commands, command_rx) = mpsc::channel();
        let (events_tx, mut events_rx) = futures::channel::mpsc::unbounded();
        let cancelled = Arc::new(AtomicBool::new(false));
        let capture_enabled = Arc::new(AtomicBool::new(true));
        let buffer = Arc::new(Mutex::new(CaptureBuffer::new()));
        let callback = Arc::new(Mutex::new(None));
        let capture = HeldCallbackFactory {
            callback: callback.clone(),
        };
        let (model_entered_tx, model_entered_rx) = mpsc::channel();
        let (model_release_tx, model_release_rx) = mpsc::channel();
        let samples_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_buffer = buffer.clone();
        let worker_capture_enabled = capture_enabled.clone();
        let worker_cancelled = cancelled.clone();
        let worker = thread::spawn(move || {
            let loader = DelayedModelLoader {
                entered: model_entered_tx,
                release: model_release_rx,
                samples_seen,
            };
            run_session(
                LocalModelStore::new(std::env::temp_dir().join("dictation-delayed-model")),
                session_id,
                command_rx,
                events_tx,
                worker_cancelled,
                worker_capture_enabled,
                worker_buffer,
                Instant::now(),
                &capture,
                &loader,
            );
        });

        model_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("прогрев модели должен начаться после старта захвата");
        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Listening)
        ));
        close_capture(&buffer, &capture_enabled);
        cancelled.store(true, Ordering::Release);
        commands.send(SessionCommand::Cancel).unwrap();
        model_release_tx.send(()).unwrap();
        worker.join().expect("рабочий поток должен завершиться");

        let mut snapshots = 0;
        loop {
            match futures::executor::block_on(events_rx.next()) {
                Some(RecognitionEvent::Snapshot(_)) => snapshots += 1,
                Some(RecognitionEvent::Stopped) => break,
                Some(_) => {}
                None => panic!("канал событий должен завершиться вместе с сессией"),
            }
        }
        assert_eq!(snapshots, 0);
    }

    /// Прогрев дольше лимита буфера завершается ошибкой, а не тихо теряет начало речи.
    #[test]
    fn warmup_buffer_overflow_reports_failure_instead_of_partial_transcript() {
        let session_id = Uuid::new_v4();
        let (_commands, command_rx) = mpsc::channel();
        let (events_tx, mut events_rx) = futures::channel::mpsc::unbounded();
        let cancelled = Arc::new(AtomicBool::new(false));
        let capture_enabled = Arc::new(AtomicBool::new(true));
        let buffer = Arc::new(Mutex::new(CaptureBuffer::new()));
        let callback = Arc::new(Mutex::new(None));
        let capture = HeldCallbackFactory {
            callback: callback.clone(),
        };
        let (model_entered_tx, model_entered_rx) = mpsc::channel();
        let (model_release_tx, model_release_rx) = mpsc::channel();
        let samples_seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let worker_buffer = buffer.clone();
        let worker_capture_enabled = capture_enabled.clone();
        let worker = thread::spawn(move || {
            let loader = DelayedModelLoader {
                entered: model_entered_tx,
                release: model_release_rx,
                samples_seen,
            };
            run_session(
                LocalModelStore::new(std::env::temp_dir().join("dictation-delayed-model")),
                session_id,
                command_rx,
                events_tx,
                cancelled,
                worker_capture_enabled,
                worker_buffer,
                Instant::now(),
                &capture,
                &loader,
            );
        });

        model_entered_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("прогрев модели должен начаться после старта захвата");
        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Listening)
        ));
        if let Some(callback) = callback
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .as_mut()
        {
            callback(
                SAMPLE_RATE,
                AudioBlock {
                    samples: vec![0.2; SAMPLE_RATE as usize * 58],
                    rms_level: 0.2,
                },
            );
        }
        assert!(
            buffer
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .ring
                .as_ref()
                .is_some_and(|ring| ring.start_sample() > 0)
        );
        model_release_tx.send(()).unwrap();
        worker.join().expect("рабочий поток должен завершиться");

        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Failed(
                RecognitionError::AudioProcessingOverloaded
            ))
        ));
        assert!(events_rx.try_recv().is_err());
    }

    /// Stop фиксирует cutoff во время decode, а затем завершает текст только прежним аудио.
    #[test]
    fn stop_during_decode_cuts_off_capture_before_final_decode() {
        let session_id = Uuid::new_v4();
        let (commands, command_rx) = mpsc::channel();
        let (events_tx, mut events_rx) = futures::channel::mpsc::unbounded();
        let cancelled = Arc::new(AtomicBool::new(false));
        let capture_enabled = Arc::new(AtomicBool::new(true));
        let buffer = Arc::new(Mutex::new(CaptureBuffer::new()));
        let callback = Arc::new(Mutex::new(None));
        let capture = HeldCallbackFactory {
            callback: callback.clone(),
        };
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker_buffer = buffer.clone();
        let worker_capture_enabled = capture_enabled.clone();
        let worker = thread::spawn(move || {
            let mut transcriber = BlockingTranscriber {
                entered: Some(entered_tx),
                release: release_rx,
                calls: 0,
            };
            run_recognition_loop(
                session_id,
                command_rx,
                events_tx,
                cancelled,
                &capture,
                &mut transcriber,
                Instant::now(),
                worker_capture_enabled,
                worker_buffer,
            );
        });

        let received_samples = entered_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("должен начаться периодический decode");
        assert_eq!(received_samples, SAMPLE_RATE as usize * 3);
        assert!(matches!(
            futures::executor::block_on(events_rx.next()),
            Some(RecognitionEvent::Listening)
        ));
        let stop_requested_at = Instant::now();
        commands
            .send(SessionCommand::Stop(stop_requested_at))
            .unwrap();
        let cutoff = schedule_capture_cutoff(capture_enabled.clone(), stop_requested_at).unwrap();
        thread::sleep(Duration::from_millis(80));
        let mut callback_guard = callback.lock().unwrap_or_else(|error| error.into_inner());
        callback_guard.as_mut().unwrap()(
            SAMPLE_RATE,
            AudioBlock {
                samples: vec![0.2; SAMPLE_RATE as usize],
                rms_level: 0.2,
            },
        );
        drop(callback_guard);
        cutoff
            .join()
            .expect("таймер должен ограничить захват во время decode");
        assert!(!capture_enabled.load(Ordering::Acquire));
        assert_eq!(
            buffer
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .ring
                .as_ref()
                .unwrap()
                .snapshot(usize::MAX)
                .samples
                .len(),
            SAMPLE_RATE as usize * 4,
            "хвост, попавший в очередь до cutoff, остаётся доступен для финализации"
        );
        release_tx.send(()).unwrap();
        worker.join().unwrap();
        *callback.lock().unwrap_or_else(|error| error.into_inner()) = None;

        let mut snapshots = Vec::new();
        while let Some(event) = futures::executor::block_on(events_rx.next()) {
            if let RecognitionEvent::Snapshot(snapshot) = event {
                snapshots.push(snapshot);
            }
        }
        assert_eq!(snapshots.len(), 2, "нужны rolling и финальный снимки");
        assert!(!snapshots[0].is_final);
        assert!(snapshots[1].is_final);
        assert_eq!(snapshots[1].text, "Записанный текст");
    }

    /// Ручная правка отменяет decode, не позволяя ему позже перезаписать текст композера.
    #[test]
    fn cancel_during_decode_suppresses_late_snapshots() {
        let session_id = Uuid::new_v4();
        let (commands, command_rx) = mpsc::channel();
        let (events_tx, mut events_rx) = futures::channel::mpsc::unbounded();
        let cancelled = Arc::new(AtomicBool::new(false));
        let capture_enabled = Arc::new(AtomicBool::new(true));
        let buffer = Arc::new(Mutex::new(CaptureBuffer::new()));
        let callback = Arc::new(Mutex::new(None));
        let capture = HeldCallbackFactory {
            callback: callback.clone(),
        };
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker_buffer = buffer.clone();
        let worker_capture_enabled = capture_enabled.clone();
        let worker_cancelled = cancelled.clone();
        let worker = thread::spawn(move || {
            let mut transcriber = BlockingTranscriber {
                entered: Some(entered_tx),
                release: release_rx,
                calls: 0,
            };
            run_recognition_loop(
                session_id,
                command_rx,
                events_tx,
                worker_cancelled,
                &capture,
                &mut transcriber,
                Instant::now(),
                worker_capture_enabled,
                worker_buffer,
            );
        });
        entered_rx
            .recv_timeout(Duration::from_secs(3))
            .expect("должен начаться периодический decode");
        close_capture(&buffer, &capture_enabled);
        cancelled.store(true, Ordering::Release);
        commands.send(SessionCommand::Cancel).unwrap();
        release_tx.send(()).unwrap();
        worker.join().unwrap();
        *callback.lock().unwrap_or_else(|error| error.into_inner()) = None;

        let mut snapshots = 0;
        while let Some(event) = futures::executor::block_on(events_rx.next()) {
            snapshots += usize::from(matches!(event, RecognitionEvent::Snapshot(_)));
        }
        assert_eq!(
            snapshots, 0,
            "отменённый decode не должен публиковать текст"
        );
    }
}

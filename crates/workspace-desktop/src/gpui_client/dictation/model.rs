//! Выбирает модель при запуске, проверяет локальный файл и скачивает его после подтверждения.
//! Сначала описаны доступные модели и хранилище, затем работа с сетью и тесты.

use std::{
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use gpui::{App, Global};
use reqwest::{Client, Response};
use sha2::{Digest, Sha256};
use tempfile::NamedTempFile;

const READ_BUFFER_SIZE: usize = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const READ_TIMEOUT: Duration = Duration::from_secs(15);
const CANCEL_CHECK_INTERVAL: Duration = Duration::from_millis(50);
const PROGRESS_LOG_STEP: u64 = 10;

/// Определяет файл модели и движок, который его открывает.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ModelKind {
    Whisper, // Мультиязычная Whisper Small Q5.1.
    #[cfg(feature = "gigaam-dictation")]
    GigaAm, // Потоковая GigaAM v4 RNN-T INT8.
}

/// Описывает один конкретный файл и его представление в окне подтверждения.
struct ModelDescriptor {
    name: &'static str,      // Имя модели для пользователя.
    directory: &'static str, // Имя каталога внутри models в профиле.
    file: &'static str,      // Имя файла, которое использует движок.
    url: &'static str,       // Адрес скачивания закреплённой версии.
    sha256: &'static str,    // Ожидаемая контрольная сумма в шестнадцатеричном виде.
    size: u64,               // Точный размер файла в байтах.
}

const WHISPER: ModelDescriptor = ModelDescriptor {
    name: "Whisper Small Q5.1",
    directory: "whisper",
    file: "ggml-small-q5_1.bin",
    url: match option_env!("WORKSPACE_DICTATION_MODEL_URL") {
        Some(url) if !url.is_empty() => url,
        _ => {
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/87cd18b47b941d2f65d09981dad23bb7d0481c77/ggml-small-q5_1.bin"
        }
    },
    sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb",
    size: 190_085_487,
};

#[cfg(feature = "gigaam-dictation")]
const GIGAAM: ModelDescriptor = ModelDescriptor {
    name: "GigaAM v4",
    directory: "gigaam",
    file: "gigaam-v4-rnnt-stream-int8.tar",
    url: "https://huggingface.co/Tdhdcd/gigaam-v4-rnnt-stream-int8-onnx/resolve/8bfa195/gigaam-v4-rnnt-stream-int8.tar",
    sha256: "819f8f3bf414c6316543119b3658c8d30d5eac038205f961d08c19518ade13a5",
    size: 250_695_680,
};

impl ModelKind {
    /// Возвращает общие данные для загрузки, проверки и показа выбранной модели.
    fn descriptor(self) -> &'static ModelDescriptor {
        match self {
            Self::Whisper => &WHISPER,
            #[cfg(feature = "gigaam-dictation")]
            Self::GigaAm => &GIGAAM,
        }
    }
}

/// Выбирает модель для экспериментальной сборки и разрешает сравнение с Whisper.
#[cfg(feature = "gigaam-dictation")]
fn configured_model(override_name: Option<&std::ffi::OsStr>) -> ModelKind {
    match override_name {
        Some(name) if name == "whisper" => ModelKind::Whisper,
        _ => ModelKind::GigaAm,
    }
}

/// Управляет одним файлом модели внутри каталога пользовательских данных.
#[derive(Clone, Debug)]
pub(in crate::gpui_client) struct LocalModelStore {
    kind: ModelKind,    // Выбранная при запуске модель для всех действий с хранилищем.
    directory: PathBuf, // Закрытый каталог, в который загружается модель.
    verification_failed: Arc<AtomicBool>, // Общий флаг: контрольная сумма файла не совпала.
    verification_succeeded: Arc<AtomicBool>, // Контрольная сумма уже подтверждена в этом процессе.
}

/// Хранилище модели, доступное композеру через общий объект приложения.
struct ModelStoreGlobal {
    store: LocalModelStore, // Путь и операции для загрузки одной модели.
}

impl Global for ModelStoreGlobal {}

/// Регистрирует хранилище модели и проверяет её наличие до появления окна.
pub(super) fn install(profile_directory: &Path, app: &mut App) {
    #[cfg(feature = "gigaam-dictation")]
    let kind = configured_model(std::env::var_os("WORKSPACE_DICTATION_MODEL").as_deref());
    #[cfg(not(feature = "gigaam-dictation"))]
    let kind = ModelKind::Whisper;
    let store = LocalModelStore::for_kind(profile_directory, kind);
    #[cfg(all(target_os = "macos", debug_assertions, not(test)))]
    let store = store.with_dev_directory(
        std::env::var_os("WORKSPACE_DEV_DICTATION_MODELS_DIR").map(PathBuf::from),
    );
    log::info!(
        "event=workspace_dictation_model_selected model={kind:?} size_bytes={} available={}",
        store.download_size(),
        matches!(store.status(), ModelStatus::Ready(_))
    );
    app.set_global(ModelStoreGlobal { store });
}

/// Возвращает копию хранилища, которую можно передать в фоновую задачу загрузки.
pub(super) fn from_app(app: &App) -> Option<LocalModelStore> {
    app.try_global::<ModelStoreGlobal>()
        .map(|global| global.store.clone())
}

/// Быстро проверяет текущее состояние модели для кнопки композера.
pub(super) fn app_status(app: &App) -> ModelStatus {
    app.try_global::<ModelStoreGlobal>()
        .map(|global| global.store.status())
        .unwrap_or(ModelStatus::Missing)
}

/// Возвращает текущее состояние после загрузки или обнаружения изменения файла.
pub(super) fn refresh(app: &mut App) -> ModelStatus {
    let Some(store) = from_app(app) else {
        return ModelStatus::Missing;
    };
    let status = store.status();
    app.set_global(ModelStoreGlobal { store });
    status
}

impl LocalModelStore {
    /// Подключает Whisper для тестов, которые передают свой профиль.
    #[cfg(test)]
    pub(super) fn new(profile_directory: impl Into<PathBuf>) -> Self {
        Self::for_kind(profile_directory, ModelKind::Whisper)
    }

    /// Создаёт доступ к выбранной модели в отдельном подкаталоге пользовательских данных.
    pub(super) fn for_kind(profile_directory: impl Into<PathBuf>, kind: ModelKind) -> Self {
        Self {
            kind,
            directory: profile_directory
                .into()
                .join("models")
                .join(kind.descriptor().directory),
            verification_failed: Arc::new(AtomicBool::new(false)),
            verification_succeeded: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Использует абсолютный каталог cargo dev, если его передал скрипт запуска.
    #[cfg(all(target_os = "macos", debug_assertions))]
    fn with_dev_directory(mut self, directory: Option<PathBuf>) -> Self {
        if let Some(directory) = directory.filter(|path| path.is_absolute()) {
            // Разные ветки могут использовать разные версии модели с одним именем файла.
            self.directory = directory.join(self.kind().descriptor().sha256);
        }
        self
    }

    /// Возвращает выбранную модель, чтобы рабочий поток мог открыть нужный движок.
    pub(super) fn kind(&self) -> ModelKind {
        self.kind
    }

    /// Возвращает имя выбранной модели для окна подтверждения загрузки.
    pub(in crate::gpui_client) fn display_name(&self) -> &'static str {
        self.kind().descriptor().name
    }

    /// Возвращает точное число байтов, которое будет скачано после подтверждения.
    pub(in crate::gpui_client) fn download_size(&self) -> u64 {
        self.kind().descriptor().size
    }

    /// Возвращает путь, который передаётся локальному распознавателю.
    pub(in crate::gpui_client) fn model_path(&self) -> PathBuf {
        self.directory.join(self.kind().descriptor().file)
    }

    /// Быстро проверяет наличие файла и ожидаемый размер без чтения всего содержимого.
    pub(in crate::gpui_client) fn status(&self) -> ModelStatus {
        self.status_for_size(self.download_size())
    }

    /// Возвращает состояние по размеру; общий флаг не даёт считать повреждённый файл готовым.
    fn status_for_size(&self, expected_size: u64) -> ModelStatus {
        if self.verification_failed.load(Ordering::Relaxed) {
            return ModelStatus::Invalid;
        }
        let path = self.model_path();
        match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() && metadata.len() == expected_size => {
                ModelStatus::Ready(path)
            }
            Ok(_) => ModelStatus::Invalid,
            Err(error) if error.kind() == io::ErrorKind::NotFound => ModelStatus::Missing,
            Err(_) => ModelStatus::Invalid,
        }
    }

    /// Один раз проверяет SHA-256 в текущем процессе; повторно использует подтверждённый файл.
    pub(in crate::gpui_client) fn verify_installed(&self) -> Result<PathBuf, ModelError> {
        let model = self.kind().descriptor();
        if self.verification_succeeded.load(Ordering::Acquire) {
            let path = self.model_path();
            if fs::metadata(&path)
                .is_ok_and(|metadata| metadata.is_file() && metadata.len() == model.size)
            {
                return Ok(path);
            }
            self.verification_succeeded.store(false, Ordering::Release);
        }
        self.verify_with(model.size, model.sha256)
    }

    /// Проверяет файл и запоминает неудачу, чтобы следующий клик предложил повторную загрузку.
    fn verify_with(
        &self,
        expected_size: u64,
        expected_sha256: &str,
    ) -> Result<PathBuf, ModelError> {
        let path = self.model_path();
        match verify_file(&path, expected_size, expected_sha256) {
            Ok(()) => {
                self.verification_failed.store(false, Ordering::Relaxed);
                self.verification_succeeded.store(true, Ordering::Release);
                Ok(path)
            }
            Err(VerifyError::Missing) => Err(ModelError::Missing),
            Err(VerifyError::Invalid) => {
                self.verification_failed.store(true, Ordering::Relaxed);
                self.verification_succeeded.store(false, Ordering::Release);
                Err(ModelError::InvalidFile)
            }
        }
    }

    /// Скачивает и проверяет модель в отдельном runtime и передаёт отмену и ход загрузки.
    /// Вызывающий код запускает эту синхронную обёртку в отдельном потоке, не в UI-потоке.
    pub(in crate::gpui_client) fn download(
        &self,
        cancelled: &AtomicBool,
        mut on_progress: impl FnMut(DownloadProgress),
    ) -> Result<PathBuf, ModelError> {
        let model = self.kind().descriptor();
        log::info!(
            "event=workspace_dictation_model_download action=user_started model={:?} size_bytes={}",
            self.kind(),
            model.size
        );
        let destination = self.model_path();
        ensure_private_directory(&self.directory).map_err(|_| {
            log::warn!(
                "event=workspace_dictation_model_download result=failed reason=storage bytes_received=0"
            );
            ModelError::Storage
        })?;
        if cancelled.load(Ordering::Relaxed) {
            log::info!(
                "event=workspace_dictation_model_download result=cancelled bytes_received=0"
            );
            return Err(ModelError::Cancelled);
        }

        let mut last_received = 0;
        let mut next_logged_percent = PROGRESS_LOG_STEP;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|_| ModelError::Network)?;
        let result = runtime.block_on(async {
            let client = build_client(CONNECT_TIMEOUT, READ_TIMEOUT)?;
            let response = send_request(&client, model.url, cancelled).await?;
            install_response(
                response,
                &self.directory,
                &destination,
                model.size,
                model.sha256,
                cancelled,
                &mut |progress| {
                    last_received = progress.received_bytes;
                    if let Some(total) = progress.total_bytes.filter(|total| *total > 0) {
                        let percent = progress.received_bytes.saturating_mul(100) / total;
                        if percent >= next_logged_percent {
                            log::debug!(
                                "event=workspace_dictation_model_download progress_percent={percent} received_bytes={} total_bytes={total}",
                                progress.received_bytes
                            );
                            next_logged_percent = percent.saturating_add(PROGRESS_LOG_STEP);
                        }
                    }
                    on_progress(progress);
                },
            )
            .await
        });
        match &result {
            Ok(_) => {
                self.verification_failed.store(false, Ordering::Relaxed);
                self.verification_succeeded.store(true, Ordering::Release);
                log::info!(
                    "event=workspace_dictation_model_download result=verified bytes_received={last_received}"
                );
            }
            Err(ModelError::Cancelled) => log::info!(
                "event=workspace_dictation_model_download result=cancelled bytes_received={last_received}"
            ),
            Err(ModelError::InvalidFile) => log::warn!(
                "event=workspace_dictation_model_download result=failed reason=integrity bytes_received={last_received}"
            ),
            Err(ModelError::Network) => log::warn!(
                "event=workspace_dictation_model_download result=failed reason=network bytes_received={last_received}"
            ),
            Err(ModelError::Storage | ModelError::Missing) => log::warn!(
                "event=workspace_dictation_model_download result=failed reason=storage bytes_received={last_received}"
            ),
        }
        result
    }
}

/// Создаёт HTTP-клиент с тайм-аутом подключения и каждого чтения из сети.
fn build_client(connect_timeout: Duration, read_timeout: Duration) -> Result<Client, ModelError> {
    Client::builder()
        .connect_timeout(connect_timeout)
        .read_timeout(read_timeout)
        .build()
        .map_err(|_| ModelError::Network)
}

/// Ожидает заголовки ответа, регулярно проверяя отмену; чтение ограничено тайм-аутом клиента.
async fn send_request(
    client: &Client,
    url: &str,
    cancelled: &AtomicBool,
) -> Result<Response, ModelError> {
    let mut request = Box::pin(client.get(url).send());
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err(ModelError::Cancelled);
        }
        match tokio::time::timeout(CANCEL_CHECK_INTERVAL, &mut request).await {
            Ok(response) => {
                return response
                    .map_err(|_| ModelError::Network)?
                    .error_for_status()
                    .map_err(|_| ModelError::Network);
            }
            Err(_) => continue,
        }
    }
}

/// Сохраняет ответ порциями, пока тело не закончится или пользователь не отменит загрузку.
async fn install_response(
    mut response: Response,
    directory: &Path,
    destination: &Path,
    expected_size: u64,
    expected_sha256: &str,
    cancelled: &AtomicBool,
    on_progress: &mut impl FnMut(DownloadProgress),
) -> Result<PathBuf, ModelError> {
    ensure_private_directory(directory).map_err(|_| ModelError::Storage)?;
    let mut pending = NamedTempFile::new_in(directory).map_err(|_| ModelError::Storage)?;
    let total_bytes = response.content_length().or(Some(expected_size));
    let mut hasher = Sha256::new();
    let mut received_bytes = 0_u64;

    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err(ModelError::Cancelled);
        }
        // Не пересоздаём future после каждого шага проверки отмены: так ожидание сетевого чтения
        // сохраняет свой тайм-аут и не может бесконечно сбрасываться бездействующим сервером.
        let mut chunk_future = Box::pin(response.chunk());
        let chunk = loop {
            if cancelled.load(Ordering::Relaxed) {
                return Err(ModelError::Cancelled);
            }
            match tokio::time::timeout(CANCEL_CHECK_INTERVAL, &mut chunk_future).await {
                Ok(chunk) => break chunk.map_err(|_| ModelError::Network)?,
                Err(_) => continue,
            }
        };
        let Some(chunk) = chunk else { break };
        write_chunk(
            &mut pending,
            &mut hasher,
            chunk.as_ref(),
            &mut received_bytes,
            expected_size,
            total_bytes,
            cancelled,
            on_progress,
        )?;
    }

    finish_install(
        pending,
        hasher,
        received_bytes,
        expected_size,
        expected_sha256,
        destination,
        cancelled,
    )
}

/// Наличие файла нужного размера; контрольную сумму проверяет `verify_installed`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(in crate::gpui_client) enum ModelStatus {
    Missing,        // Модель ещё не скачана.
    Ready(PathBuf), // Модель есть и её размер совпадает с ожидаемым.
    Invalid, // Проверка контрольной суммы не прошла; следующая попытка предлагает скачать модель заново.
}

/// Снимок передачи файла, пригодный для полосы прогресса в GPUI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::gpui_client) struct DownloadProgress {
    pub(in crate::gpui_client) received_bytes: u64, // Число уже записанных байтов.
    pub(in crate::gpui_client) total_bytes: Option<u64>, // Полный ожидаемый размер или None, если сервер его не сообщил.
}

/// Безопасная для интерфейса причина неудачи загрузки модели.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::gpui_client) enum ModelError {
    Network,     // Не удалось получить весь ответ сервера.
    Storage,     // Не удалось записать файл в пользовательские данные.
    InvalidFile, // Файл загрузился, но не совпали ожидаемый размер или SHA-256.
    Cancelled,   // Пользователь отменил загрузку.
    Missing,     // Проверяемый файл модели отсутствует.
}

impl std::fmt::Display for ModelError {
    /// Возвращает короткое сообщение без сетевых адресов и локальных путей.
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::Network => "Не удалось загрузить модель распознавания речи",
            Self::Storage => "Не удалось сохранить модель распознавания речи",
            Self::InvalidFile => "Загруженная модель не прошла проверку",
            Self::Cancelled => "Загрузка модели отменена",
            Self::Missing => "Локальная модель не найдена",
        })
    }
}

impl std::error::Error for ModelError {}

/// Проверяет размер и контрольную сумму уже сохранённого файла.
fn verify_file(path: &Path, expected_size: u64, expected_sha256: &str) -> Result<(), VerifyError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(VerifyError::Missing),
        Err(_) => return Err(VerifyError::Invalid),
    };
    if !metadata.is_file() || metadata.len() != expected_size {
        return Err(VerifyError::Invalid);
    }

    let mut file = fs::File::open(path).map_err(|_| VerifyError::Invalid)?;
    let actual = hash_reader(&mut file).map_err(|_| VerifyError::Invalid)?;
    if actual == expected_sha256 {
        Ok(())
    } else {
        Err(VerifyError::Invalid)
    }
}

/// Результат проверки файла без деталей для UI.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum VerifyError {
    Missing, // Файл ещё не создан.
    Invalid, // Невозможно прочитать файл или содержимое не совпало.
}

/// Записывает поток во временный файл, проверяет его и только затем заменяет целевой файл.
#[cfg(test)]
#[allow(clippy::too_many_arguments)] // В тесте явно передаются фикстуры и ожидаемые данные модели.
fn install_from_reader(
    reader: &mut impl Read,
    directory: &Path,
    destination: &Path,
    total_bytes: Option<u64>,
    expected_size: u64,
    expected_sha256: &str,
    cancelled: &AtomicBool,
    on_progress: &mut impl FnMut(DownloadProgress),
) -> Result<PathBuf, ModelError> {
    ensure_private_directory(directory).map_err(|_| ModelError::Storage)?;
    let mut pending = NamedTempFile::new_in(directory).map_err(|_| ModelError::Storage)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; READ_BUFFER_SIZE];
    let mut received_bytes = 0_u64;

    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Err(ModelError::Cancelled);
        }
        let count = reader.read(&mut buffer).map_err(|_| ModelError::Network)?;
        if count == 0 {
            break;
        }
        write_chunk(
            &mut pending,
            &mut hasher,
            &buffer[..count],
            &mut received_bytes,
            expected_size,
            total_bytes,
            cancelled,
            on_progress,
        )?;
    }

    finish_install(
        pending,
        hasher,
        received_bytes,
        expected_size,
        expected_sha256,
        destination,
        cancelled,
    )
}

/// Записывает один сетевой фрагмент и сообщает его прогресс после успешной записи.
#[allow(clippy::too_many_arguments)] // Параметры описывают один шаг общего синхронного и сетевого потока.
fn write_chunk(
    pending: &mut NamedTempFile,
    hasher: &mut Sha256,
    chunk: &[u8],
    received_bytes: &mut u64,
    expected_size: u64,
    total_bytes: Option<u64>,
    cancelled: &AtomicBool,
    on_progress: &mut impl FnMut(DownloadProgress),
) -> Result<(), ModelError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(ModelError::Cancelled);
    }
    *received_bytes = received_bytes
        .checked_add(chunk.len() as u64)
        .ok_or(ModelError::InvalidFile)?;
    if *received_bytes > expected_size {
        return Err(ModelError::InvalidFile);
    }
    pending.write_all(chunk).map_err(|_| ModelError::Storage)?;
    hasher.update(chunk);
    on_progress(DownloadProgress {
        received_bytes: *received_bytes,
        total_bytes,
    });
    Ok(())
}

/// Проверяет завершённый поток и только затем заменяет файл модели.
fn finish_install(
    pending: NamedTempFile,
    hasher: Sha256,
    received_bytes: u64,
    expected_size: u64,
    expected_sha256: &str,
    destination: &Path,
    cancelled: &AtomicBool,
) -> Result<PathBuf, ModelError> {
    if cancelled.load(Ordering::Relaxed) {
        return Err(ModelError::Cancelled);
    }
    let actual_sha256 = format!("{:x}", hasher.finalize());
    if received_bytes != expected_size || actual_sha256 != expected_sha256 {
        return Err(ModelError::InvalidFile);
    }

    pending
        .as_file()
        .sync_all()
        .map_err(|_| ModelError::Storage)?;
    pending
        .persist(destination)
        .map_err(|_| ModelError::Storage)?;
    Ok(destination.to_owned())
}

/// Вычисляет SHA-256 потока порциями, не загружая весь файл в память.
fn hash_reader(reader: &mut impl Read) -> io::Result<String> {
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; READ_BUFFER_SIZE];
    loop {
        let count = reader.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        hasher.update(&buffer[..count]);
    }
    Ok(format!("{:x}", hasher.finalize()))
}

/// Создаёт закрытый каталог модели и не меняет права существующего профиля.
fn ensure_private_directory(directory: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(directory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io::{Cursor, Read, Write},
        net::TcpListener,
        sync::{Arc, atomic::AtomicBool, mpsc},
        thread,
        time::Instant,
    };

    /// Предлагает GigaAM в экспериментальной сборке и учитывает явный выбор Whisper при запуске.
    #[cfg(feature = "gigaam-dictation")]
    #[test]
    fn experimental_startup_defaults_to_gigaam() {
        use std::ffi::OsStr;

        assert_eq!(configured_model(None), ModelKind::GigaAm);
        assert_eq!(
            configured_model(Some(OsStr::new("whisper"))),
            ModelKind::Whisper
        );
    }

    /// Готовый файл Whisper в профиле не заменяет выбранный для скачивания GigaAM.
    #[cfg(feature = "gigaam-dictation")]
    #[test]
    fn selected_model_has_its_own_download_details_and_file() {
        let profile = tempfile::tempdir().unwrap();
        let whisper = LocalModelStore::new(profile.path());
        let gigaam = LocalModelStore::for_kind(profile.path(), ModelKind::GigaAm);
        let whisper_path = whisper.model_path();
        fs::create_dir_all(whisper_path.parent().unwrap()).unwrap();
        fs::File::create(&whisper_path)
            .unwrap()
            .set_len(whisper.download_size())
            .unwrap();

        assert_eq!(whisper.status(), ModelStatus::Ready(whisper_path));
        assert_eq!(gigaam.display_name(), "GigaAM v4");
        assert_eq!(gigaam.download_size(), 250_695_680);
        assert_eq!(
            gigaam.model_path(),
            profile
                .path()
                .join("models/gigaam/gigaam-v4-rnnt-stream-int8.tar")
        );
        assert_eq!(gigaam.status(), ModelStatus::Missing);
    }

    /// Скачивает выбранный архив из чистого профиля и заново проверяет его при следующем запуске.
    #[cfg(feature = "gigaam-dictation")]
    #[test]
    #[ignore = "скачивает около 239 МиБ с Hugging Face"]
    fn gigaam_downloads_verified_package() {
        let profile = tempfile::tempdir().unwrap();
        let store = LocalModelStore::for_kind(profile.path(), ModelKind::GigaAm);
        assert_eq!(store.status(), ModelStatus::Missing);

        let mut received = 0;
        let path = store
            .download(&AtomicBool::new(false), |progress| {
                received = progress.received_bytes;
            })
            .expect("закреплённый архив GigaAM должен скачаться и пройти проверку SHA-256");
        assert_eq!(path, store.model_path());
        assert_eq!(received, store.download_size());

        let reopened = LocalModelStore::for_kind(profile.path(), ModelKind::GigaAm);
        assert_eq!(reopened.verify_installed(), Ok(path));
    }

    /// После удаления временного профиля новый запуск видит ту же модель cargo dev.
    #[cfg(all(target_os = "macos", debug_assertions))]
    #[test]
    fn dev_model_survives_test_profile_recreation() {
        let dev_directory = tempfile::tempdir().unwrap();
        let profile = tempfile::tempdir().unwrap();
        let store = LocalModelStore::new(profile.path())
            .with_dev_directory(Some(dev_directory.path().to_owned()));
        let path = dev_directory.path().join(WHISPER.sha256).join(WHISPER.file);
        let bytes = b"test model";
        let size = bytes.len() as u64;
        assert_eq!(store.model_path(), path);
        ensure_private_directory(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        profile.close().unwrap();

        let new_profile = tempfile::tempdir().unwrap();
        let ordinary_store = LocalModelStore::new(new_profile.path()).with_dev_directory(None);
        assert_eq!(
            ordinary_store.model_path(),
            new_profile.path().join("models/whisper").join(WHISPER.file)
        );
        assert_eq!(ordinary_store.status_for_size(size), ModelStatus::Missing);

        let dev_store = ordinary_store.with_dev_directory(Some(dev_directory.path().to_owned()));
        let digest = format!("{:x}", Sha256::digest(bytes));
        assert_eq!(dev_store.verify_with(size, &digest), Ok(path));
    }

    /// Возвращает сетевую ошибку, если сервер принимает запрос, но не отдаёт заголовки ответа.
    #[test]
    fn request_times_out_while_server_stalls_before_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (accepted_sender, accepted_receiver) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = connection.read(&mut request);
            accepted_sender.send(()).unwrap();
            thread::sleep(Duration::from_millis(250));
        });
        let client = build_client(Duration::from_secs(1), Duration::from_millis(50)).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let cancelled = AtomicBool::new(false);
        let started = Instant::now();

        let result = runtime.block_on(send_request(
            &client,
            &format!("http://{address}"),
            &cancelled,
        ));

        assert!(
            accepted_receiver
                .recv_timeout(Duration::from_secs(1))
                .is_ok()
        );
        assert!(matches!(result, Err(ModelError::Network)));
        assert!(started.elapsed() < Duration::from_secs(1));
        server.join().unwrap();
    }

    /// Прерывает ожидание заголовков вскоре после отмены, даже если сервер молчит.
    #[test]
    fn cancellation_interrupts_wait_for_response_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (accepted_sender, accepted_receiver) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = connection.read(&mut request);
            accepted_sender.send(()).unwrap();
            thread::sleep(Duration::from_millis(250));
        });
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_from_thread = cancelled.clone();
        let cancel_thread = thread::spawn(move || {
            accepted_receiver
                .recv_timeout(Duration::from_secs(1))
                .unwrap();
            thread::sleep(Duration::from_millis(25));
            cancel_from_thread.store(true, Ordering::Relaxed);
        });
        let client = build_client(Duration::from_secs(1), Duration::from_secs(1)).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let started = Instant::now();

        let result = runtime.block_on(send_request(
            &client,
            &format!("http://{address}"),
            &cancelled,
        ));

        assert!(matches!(result, Err(ModelError::Cancelled)));
        assert!(started.elapsed() < Duration::from_millis(200));
        cancel_thread.join().unwrap();
        server.join().unwrap();
    }

    /// Прерывает чтение тела, если сервер прислал заголовки, но удерживает соединение открытым.
    #[test]
    fn cancellation_interrupts_wait_for_response_body() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let (headers_sender, headers_receiver) = mpsc::channel();
        let server = thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = connection.read(&mut request);
            connection
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\nConnection: close\r\n\r\n")
                .unwrap();
            connection.flush().unwrap();
            headers_sender.send(()).unwrap();
            thread::sleep(Duration::from_millis(250));
        });
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel_from_thread = cancelled.clone();
        let cancel_thread = thread::spawn(move || {
            headers_receiver
                .recv_timeout(Duration::from_secs(1))
                .unwrap();
            thread::sleep(Duration::from_millis(25));
            cancel_from_thread.store(true, Ordering::Relaxed);
        });
        let client = build_client(Duration::from_secs(1), Duration::from_secs(1)).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let response = runtime
            .block_on(send_request(
                &client,
                &format!("http://{address}"),
                &cancelled,
            ))
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("cancelled.bin");
        let started = Instant::now();

        let result = runtime.block_on(install_response(
            response,
            directory.path(),
            &destination,
            4,
            "unused-unless-complete",
            &cancelled,
            &mut |_| {},
        ));

        assert!(matches!(result, Err(ModelError::Cancelled)));
        assert!(started.elapsed() < Duration::from_millis(200));
        assert!(!destination.exists());
        cancel_thread.join().unwrap();
        server.join().unwrap();
    }

    /// Принимает медленные фрагменты, если каждый отдельный сетевой read укладывается в тайм-аут.
    #[test]
    fn slow_body_can_span_many_read_timeouts() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let mut request = [0; 1024];
            let _ = connection.read(&mut request);
            connection
                .write_all(
                    b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            connection.flush().unwrap();
            for byte in *b"abcd" {
                thread::sleep(Duration::from_millis(40));
                connection.write_all(b"1\r\n").unwrap();
                connection.write_all(&[byte]).unwrap();
                connection.write_all(b"\r\n").unwrap();
                connection.flush().unwrap();
            }
            connection.write_all(b"0\r\n\r\n").unwrap();
            connection.flush().unwrap();
        });
        let client = build_client(Duration::from_secs(1), Duration::from_millis(100)).unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let cancelled = AtomicBool::new(false);
        let response = runtime
            .block_on(send_request(
                &client,
                &format!("http://{address}"),
                &cancelled,
            ))
            .unwrap();
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("slow.bin");
        let expected = b"abcd";
        let digest = format!("{:x}", Sha256::digest(expected));
        let started = Instant::now();

        let installed = runtime
            .block_on(install_response(
                response,
                directory.path(),
                &destination,
                expected.len() as u64,
                &digest,
                &cancelled,
                &mut |_| {},
            ))
            .unwrap();

        assert!(started.elapsed() > Duration::from_millis(100));
        assert_eq!(fs::read(installed).unwrap(), expected);
        server.join().unwrap();
    }

    /// Проверяет, что модель становится доступна только после проверки и атомарной записи.
    #[test]
    fn installs_verified_model_and_reports_progress() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("ggml-small-q5_1.bin");
        let bytes = b"test model bytes";
        let digest = format!("{:x}", Sha256::digest(bytes));
        fs::write(&destination, b"old incomplete model").unwrap();
        let mut reader = Cursor::new(bytes);
        let cancelled = AtomicBool::new(false);
        let mut updates = Vec::new();

        let installed = install_from_reader(
            &mut reader,
            directory.path(),
            &destination,
            Some(bytes.len() as u64),
            bytes.len() as u64,
            &digest,
            &cancelled,
            &mut |progress| updates.push(progress),
        )
        .unwrap();

        assert_eq!(installed, destination);
        assert_eq!(fs::read(&installed).unwrap(), bytes);
        assert_eq!(updates.last().unwrap().received_bytes, bytes.len() as u64);
        assert_eq!(verify_file(&installed, bytes.len() as u64, &digest), Ok(()));
    }

    /// Оставляет прежний файл нетронутым, если загрузка имеет неверную контрольную сумму.
    #[test]
    fn rejects_unverified_bytes_without_replacing_existing_model() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("ggml-small-q5_1.bin");
        fs::write(&destination, b"old verified model").unwrap();
        let old_bytes = fs::read(&destination).unwrap();
        let mut reader = Cursor::new(b"wrong model bytes");
        let cancelled = AtomicBool::new(false);

        let result = install_from_reader(
            &mut reader,
            directory.path(),
            &destination,
            Some(17),
            17,
            "not-the-real-hash",
            &cancelled,
            &mut |_| {},
        );

        assert_eq!(result, Err(ModelError::InvalidFile));
        assert_eq!(fs::read(destination).unwrap(), old_bytes);
    }

    /// Удаляет временный файл и не создаёт целевую модель при отмене загрузки.
    #[test]
    fn cancellation_does_not_publish_partial_model() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("ggml-small-q5_1.bin");
        let bytes = b"test model bytes";
        let digest = format!("{:x}", Sha256::digest(bytes));
        let mut reader = Cursor::new(bytes);
        let cancelled = AtomicBool::new(true);

        let result = install_from_reader(
            &mut reader,
            directory.path(),
            &destination,
            Some(bytes.len() as u64),
            bytes.len() as u64,
            &digest,
            &cancelled,
            &mut |_| {},
        );

        assert_eq!(result, Err(ModelError::Cancelled));
        assert!(!destination.exists());
    }

    /// Отличает отсутствующую модель от повреждённого файла.
    #[test]
    fn verification_checks_size_and_checksum() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("ggml-small-q5_1.bin");
        assert_eq!(verify_file(&path, 3, "abc"), Err(VerifyError::Missing));
        fs::write(&path, b"bad").unwrap();
        assert_eq!(verify_file(&path, 3, "abc"), Err(VerifyError::Invalid));
        let good = b"abc";
        fs::write(&path, good).unwrap();
        assert_eq!(
            verify_file(&path, 3, &format!("{:x}", Sha256::digest(good))),
            Ok(())
        );
    }

    /// После ошибки SHA-256 клон хранилища помечает файл повреждённым для следующего клика.
    #[test]
    fn checksum_failure_marks_same_size_model_unavailable_across_store_clones() {
        let directory = tempfile::tempdir().unwrap();
        let store = LocalModelStore {
            kind: ModelKind::Whisper,
            directory: directory.path().to_owned(),
            verification_failed: Arc::new(AtomicBool::new(false)),
            verification_succeeded: Arc::new(AtomicBool::new(false)),
        };
        let clone = store.clone();
        fs::write(store.model_path(), b"bad").unwrap();

        assert!(matches!(store.status_for_size(3), ModelStatus::Ready(_)));
        assert_eq!(
            clone.verify_with(3, &format!("{:x}", Sha256::digest(b"good"))),
            Err(ModelError::InvalidFile)
        );
        assert_eq!(store.status_for_size(3), ModelStatus::Invalid);
        assert_eq!(clone.status_for_size(3), ModelStatus::Invalid);
    }
}

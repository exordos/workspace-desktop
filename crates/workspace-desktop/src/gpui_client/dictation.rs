//! Подключает локальную модель, аудиозахват и распознавание для голосового ввода.
//! Сначала доступны модель и события для GPUI, затем идут отдельные части захвата и распознавания.

mod audio;
#[cfg(feature = "gigaam-dictation")]
mod gigaam;
mod model;
mod recognition;

pub(super) use model::{DownloadProgress, LocalModelStore, ModelError, ModelStatus};
pub(super) use recognition::{
    ModelCacheStatus, model_cache_status, set_memory_saver, subscribe_model_cache_status,
    unload_model_now,
};
#[allow(unused_imports)] // Снимки входят в контракт диктовки для соседних частей GPUI-клиента.
pub use recognition::{RecognitionError, RecognitionEvent, RecognitionSession, TranscriptSnapshot};

use std::path::Path;

use crate::gpui_client::preferences::Preferences;
use gpui::App;

/// Включает диктовку на macOS и в экспериментальной сборке Windows с GigaAM.
pub(super) fn ui_enabled(_app: &App) -> bool {
    #[cfg(all(test, feature = "gpui-test"))]
    if _app.has_global::<EnableDictationUi>() {
        return true;
    }
    cfg!(any(
        target_os = "macos",
        all(target_os = "windows", feature = "gigaam-dictation")
    ))
}

/// Включает интерфейс в одном тестовом приложении на любой платформе.
#[cfg(all(test, feature = "gpui-test"))]
pub(super) struct EnableDictationUi;

#[cfg(all(test, feature = "gpui-test"))]
impl gpui::Global for EnableDictationUi {}

/// Регистрирует путь модели в профиле и проверяет её наличие без чтения всего файла.
pub(super) fn install(profile: &Path, app: &mut App) {
    model::install(profile, app);
    let memory_saver = Preferences::dictation_memory_saver(app);
    if let Some(store) = model::from_app(app) {
        recognition::install_model_cache(store, memory_saver);
    }
}

/// Возвращает хранилище модели, установленное перед созданием окна.
pub(super) fn model_store(app: &App) -> LocalModelStore {
    model::from_app(app).expect("хранилище модели устанавливается до создания окна")
}

/// Возвращает быстрое состояние доступности модели для интерфейса композера.
pub(super) fn model_status(app: &App) -> ModelStatus {
    model::app_status(app)
}

/// Обновляет быстрое состояние после завершения или отмены скачивания модели.
pub(super) fn refresh_model_status(app: &mut App) -> ModelStatus {
    let status = model::refresh(app);
    if matches!(status, ModelStatus::Ready(_))
        && let Some(store) = model::from_app(app)
    {
        // Первое скачивание прогревается сразу; при следующем запуске Economy не прогревается.
        recognition::warm_model_async(store);
    }
    status
}
